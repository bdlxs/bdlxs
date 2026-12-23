//! Portefeuille en ligne de commande : clés P2WPKH dans `<datadir>/wallet.json` (mode 600),
//! solde et envoi par le RPC local du nœud.

use crate::address::{p2wpkh_address, p2wpkh_script, script_from_address};
use crate::header::{hex_to_internal, internal_to_hex};
use crate::mempool::DEFAULT_MIN_RELAY_FEE_PER_KB;
use crate::mining::to_hex;
use crate::params::{self, COIN};
use crate::rpc_client::RpcClient;
use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
use ripemd::Ripemd160;
use secp256k1::{Message, PublicKey, Secp256k1, SecretKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;

/// Sortie de monnaie plus petite que ce seuil : laissée en frais (poussière P2WPKH).
const DUST: i64 = 294;
const USAGE: &str =
    "usage : monnaie wallet new|address|balance|send ADRESSE MONTANT [--fee-rate UNITÉS_PAR_VB]";
/// Taux au-delà duquel des frais ne sont jamais payés sans avoir été demandés.
const MAX_AUTO_FEE_RATE: i64 = 100 * DEFAULT_MIN_RELAY_FEE_PER_KB;
const SIGHASH_ALL: u32 = 1;
/// Clés tirées d'avance par `wallet new` : une sauvegarde faite à la création couvre les
/// `KEYPOOL_SIZE` premières adresses et monnaies rendues.
pub const KEYPOOL_SIZE: usize = 100;

/// Accès au RPC du nœud (réel ou simulé en test).
pub trait NodeRpc {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

impl NodeRpc for RpcClient {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        RpcClient::call(self, method, params)
    }
}

#[derive(Clone)]
pub struct Wallet {
    network: String,
    keys: Vec<SecretKey>,
    /// Clés déjà données (adresses ou monnaie) ; les suivantes forment la réserve.
    used: usize,
}

/// N'affiche jamais les clés privées.
impl std::fmt::Debug for Wallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Wallet {{ network: {}, keys: {} }}",
            self.network,
            self.keys.len()
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Balance {
    pub available: i64,
    pub maturing: i64,
}

/// Pièce non dépensée du portefeuille.
#[derive(Debug, Clone)]
pub struct Coin {
    pub outpoint: OutPoint,
    pub value: i64,
    pub height: u32,
    /// Récompense de minage.
    pub coinbase: bool,
    pub confirmations: u32,
    pub spendable: bool,
    /// Indice de sa clé (voir `Wallet::address`).
    pub key: usize,
}

/// Envoi signé, à montrer avant de le diffuser.
pub struct Draft {
    pub tx: Transaction,
    pub amount: i64,
    pub fee: i64,
    /// Monnaie rendue au portefeuille.
    pub change: i64,
    /// Clés du portefeuille quand l'envoi a été préparé, puis une fois envoyé.
    base: (usize, usize),
    after: Wallet,
}

/// Montant en pièces, au plus 8 décimales : `"1.5"` → 150 000 000 unités.
pub fn parse_amount(s: &str) -> Result<i64, String> {
    let bad = || format!("montant invalide : {s:?} (ex. 1.5, au plus 8 décimales)");
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if int.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 8
        || (s.contains('.') && frac.is_empty())
        || int.len() > 10
    {
        return Err(bad());
    }
    let whole: i64 = int.parse().map_err(|_| bad())?;
    let frac_units: i64 = format!("{frac:0<8}").parse().map_err(|_| bad())?;
    let v = whole
        .checked_mul(COIN)
        .and_then(|v| v.checked_add(frac_units))
        .ok_or_else(bad)?;
    if v <= 0 || v > params::MAX_MONEY {
        return Err(bad());
    }
    Ok(v)
}

/// Montant en pièces, avec 8 décimales.
pub fn format_amount(v: i64) -> String {
    format!("{}.{:08}", v / COIN, v % COIN)
}

fn random_key() -> Result<SecretKey, String> {
    let mut f = std::fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom : {e}"))?;
    loop {
        let mut b = [0u8; 32];
        f.read_exact(&mut b)
            .map_err(|e| format!("/dev/urandom : {e}"))?;
        if let Ok(k) = SecretKey::from_slice(&b) {
            return Ok(k);
        }
    }
}

fn hash160(data: &[u8]) -> [u8; 20] {
    Ripemd160::digest(Sha256::digest(data)).into()
}

/// Écrit `content` dans `path` en mode 600, par un fichier temporaire renommé (jamais à moitié écrit).
pub fn write_private(path: &Path, content: &[u8], create_new: bool) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let open = |p: &Path, new: bool| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).mode(0o600);
        if new {
            o.create_new(true);
        } else {
            o.create(true).truncate(true);
        }
        o.open(p)
    };
    if create_new {
        let mut f = open(path, true).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{} existe déjà : portefeuille conservé", path.display())
            }
            _ => format!("{} : {e}", path.display()),
        })?;
        f.write_all(content)
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("{} : {e}", path.display()))?;
        return Ok(());
    }
    let tmp = path.with_extension("json.tmp");
    // Un reste d'enregistrement interrompu garderait ses permissions : toujours repartir à neuf.
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{} : {e}", tmp.display())),
    }
    let mut f = open(&tmp, true).map_err(|e| format!("{} : {e}", tmp.display()))?;
    f.write_all(content)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("{} : {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{} : {e}", path.display()))
}

/// `wallet new` : crée un portefeuille vide ; refuse d'écraser un fichier existant.
pub fn create_wallet(path: &Path, network: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))?;
    }
    let keys: Vec<Value> = (0..KEYPOOL_SIZE)
        .map(|_| random_key().map(|k| json!({"secret": to_hex(&k.secret_bytes())})))
        .collect::<Result<_, _>>()?;
    let content = json!({"version": 1, "network": network, "keys": keys, "used": 0}).to_string();
    write_private(path, content.as_bytes(), true)
}

impl Wallet {
    pub fn from_secrets(network: &str, secrets: Vec<[u8; 32]>) -> Result<Wallet, String> {
        let keys = secrets
            .iter()
            .map(|s| SecretKey::from_slice(s).map_err(|_| "clé privée invalide".to_string()))
            .collect::<Result<_, _>>()?;
        let used = secrets.len();
        Ok(Wallet {
            network: network.to_string(),
            keys,
            used,
        })
    }

    pub fn load(path: &Path, network: &str) -> Result<Wallet, String> {
        let raw = match std::fs::read(path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "aucun portefeuille, lancez wallet new ({})",
                    path.display()
                ))
            }
            Err(e) => return Err(format!("{} : {e}", path.display())),
        };
        let v: Value = serde_json::from_slice(&raw)
            .map_err(|e| format!("{} illisible : {e}", path.display()))?;
        if v["version"] != 1 {
            return Err(format!(
                "{} : version de portefeuille inconnue",
                path.display()
            ));
        }
        let found = v["network"].as_str().unwrap_or("?");
        if found != network {
            return Err(format!("portefeuille du réseau {found}, pas {network}"));
        }
        let mut secrets = Vec::new();
        for k in v["keys"].as_array().ok_or("liste de clés absente")? {
            let hex = k["secret"].as_str().ok_or("clé sans secret")?;
            let bytes = crate::mining::from_hex(hex)
                .filter(|b| b.len() == 32)
                .ok_or("clé illisible")?;
            secrets.push(bytes.try_into().unwrap());
        }
        let mut w = Wallet::from_secrets(network, secrets)?;
        // Ancien format sans « used » : toutes les clés sont considérées comme données.
        if let Some(u) = v["used"].as_u64() {
            w.used = (u as usize).min(w.keys.len());
        }
        Ok(w)
    }

    /// Prochaine clé de la réserve (une nouvelle clé aléatoire si elle est vide).
    fn take_key(&mut self) -> Result<usize, String> {
        if self.used == self.keys.len() {
            self.keys.push(random_key()?);
        }
        self.used += 1;
        Ok(self.used - 1)
    }

    /// Réserve vide : les clés suivantes ne sont pas dans les sauvegardes déjà faites.
    pub fn keypool_empty(&self) -> bool {
        self.used >= self.keys.len()
    }

    /// Clés données (adresses et monnaies rendues), puis clés en tout.
    pub fn key_counts(&self) -> (usize, usize) {
        (self.used, self.keys.len())
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let keys: Vec<Value> = self
            .keys
            .iter()
            .map(|k| json!({"secret": to_hex(&k.secret_bytes())}))
            .collect();
        let content =
            json!({"version": 1, "network": self.network, "keys": keys, "used": self.used})
                .to_string();
        write_private(path, content.as_bytes(), false)
    }

    #[cfg(test)]
    pub fn secrets_hex(&self) -> Vec<String> {
        self.keys
            .iter()
            .map(|k| to_hex(&k.secret_bytes()))
            .collect()
    }

    fn pubkey(&self, i: usize) -> PublicKey {
        PublicKey::from_secret_key(&Secp256k1::signing_only(), &self.keys[i])
    }

    fn pubkey_hash(&self, i: usize) -> [u8; 20] {
        hash160(&self.pubkey(i).serialize())
    }

    pub fn script(&self, i: usize) -> Vec<u8> {
        p2wpkh_script(&self.pubkey_hash(i))
    }

    pub fn address(&self, i: usize) -> String {
        p2wpkh_address(&self.pubkey_hash(i))
    }

    /// Ajoute une clé, l'enregistre, puis renvoie son adresse.
    pub fn new_address(&mut self, path: &Path) -> Result<String, String> {
        let i = self.take_key()?;
        self.save(path)?;
        Ok(self.address(i))
    }

    /// Pièces du portefeuille dans la chaîne.
    pub fn coins(&self, rpc: &dyn NodeRpc) -> Result<Vec<Coin>, String> {
        let scripts: Vec<Vec<u8>> = (0..self.keys.len()).map(|i| self.script(i)).collect();
        let hexes: Vec<String> = scripts.iter().map(|s| to_hex(s)).collect();
        let mut coins = Vec::new();
        for chunk in hexes.chunks(crate::mining::MAX_LISTUNSPENT_SCRIPTS) {
            let list = rpc.call("listunspent", json!([chunk]))?;
            for c in list.as_array().ok_or("réponse listunspent invalide")? {
                let value = c["value"].as_i64().ok_or("montant invalide")?;
                let script = c["script"]
                    .as_str()
                    .and_then(crate::mining::from_hex)
                    .unwrap_or_default();
                let Some(key) = scripts.iter().position(|s| *s == script) else {
                    continue;
                };
                let txid = c["txid"]
                    .as_str()
                    .filter(|t| t.len() == 64)
                    .ok_or("txid invalide")?;
                coins.push(Coin {
                    outpoint: OutPoint {
                        txid: hex_to_internal(txid),
                        vout: c["vout"].as_u64().ok_or("vout invalide")? as u32,
                    },
                    value,
                    height: c["height"].as_u64().unwrap_or(0) as u32,
                    coinbase: c["coinbase"] == true,
                    confirmations: c["confirmations"].as_u64().unwrap_or(0) as u32,
                    spendable: c["spendable"] == true,
                    key,
                });
            }
        }
        Ok(coins)
    }

    pub fn balance(&self, rpc: &dyn NodeRpc) -> Result<Balance, String> {
        let coins = self.coins(rpc)?;
        let sum = |spendable: bool| {
            let kept = coins.iter().filter(|c| c.spendable == spendable);
            kept.map(|c| c.value).sum()
        };
        Ok(Balance {
            available: sum(true),
            maturing: sum(false),
        })
    }

    fn sign(&self, tx: &mut Transaction, inputs: &[&Coin]) {
        let secp = Secp256k1::signing_only();
        tx.witnesses = vec![vec![]; inputs.len()];
        for (i, u) in inputs.iter().enumerate() {
            let h = self.pubkey_hash(u.key);
            let mut code = vec![0x76, 0xa9, 0x14];
            code.extend_from_slice(&h);
            code.extend_from_slice(&[0x88, 0xac]);
            let digest = crate::script::sighash_v0(tx, i, &code, u.value, SIGHASH_ALL);
            let msg = Message::from_slice(&digest).expect("32 octets");
            let mut sig = secp
                .sign_ecdsa(&msg, &self.keys[u.key])
                .serialize_der()
                .to_vec();
            sig.push(SIGHASH_ALL as u8);
            tx.witnesses[i] = vec![sig, self.pubkey(u.key).serialize().to_vec()];
        }
    }

    /// Taux de frais d'un envoi, en unités par millier de vB : celui demandé (`chosen`), sinon le
    /// minimum du nœud, avec une marge si son mempool est plein.
    fn fee_rate(rpc: &dyn NodeRpc, chosen: Option<i64>) -> Result<i64, String> {
        // Un nœud plus ancien ne donne pas ce taux : minimum ordinaire.
        let min = rpc
            .call("getmempoolinfo", json!([]))
            .ok()
            .and_then(|v| v["minrate"].as_i64())
            .unwrap_or(0)
            .max(DEFAULT_MIN_RELAY_FEE_PER_KB);
        let per_vb = |r: i64| (r + 999) / 1000;
        match chosen {
            Some(r) if r < min => Err(format!(
                "frais trop bas : le nœud demande au moins {} unité(s) par vB en ce moment",
                per_vb(min)
            )),
            Some(r) => Ok(r),
            None if min == DEFAULT_MIN_RELAY_FEE_PER_KB => Ok(min),
            None if min <= MAX_AUTO_FEE_RATE => Ok(min + min / 4),
            None => Err(format!(
                "frais très élevés en ce moment : au moins {} unités par vB. Attendez, ou \
                 choisissez-les avec --fee-rate N",
                per_vb(min)
            )),
        }
    }

    /// Envoie `amount` à `dest`, monnaie rendue sur une nouvelle adresse ; renvoie le txid.
    pub fn send(
        &mut self,
        path: &Path,
        rpc: &dyn NodeRpc,
        dest: &str,
        amount: i64,
        fee_rate: Option<i64>,
    ) -> Result<String, String> {
        let draft = self.prepare(rpc, dest, amount, fee_rate, &|_| false)?;
        self.keep_change(path, &draft)?;
        broadcast(rpc, &draft.tx)
    }

    /// Prépare un envoi sans rien enregistrer ni envoyer, et sans les pièces `reserved` (déjà
    /// prises par un envoi en attente).
    pub fn prepare(
        &self,
        rpc: &dyn NodeRpc,
        dest: &str,
        amount: i64,
        fee_rate: Option<i64>,
        reserved: &dyn Fn(&OutPoint) -> bool,
    ) -> Result<Draft, String> {
        let dest_script = script_from_address(dest)?;
        let rate = Self::fee_rate(rpc, fee_rate)?;
        let (mut coins, immature): (Vec<Coin>, Vec<Coin>) =
            self.coins(rpc)?.into_iter().partition(|c| c.spendable);
        let maturing: i64 = immature.iter().map(|c| c.value).sum();
        coins.retain(|c| !reserved(&c.outpoint));
        coins.sort_by(|a, b| b.value.cmp(&a.value));
        // La clé de monnaie est prise maintenant mais enregistrée seulement si l'envoi part.
        let mut after = self.clone();
        let change_index = after.take_key()?;
        let change_script = after.script(change_index);
        let build = |inputs: &[&Coin], change: Option<i64>| {
            let mut outputs = vec![TxOut {
                value: amount,
                script_pubkey: dest_script.clone(),
            }];
            if let Some(c) = change {
                outputs.push(TxOut {
                    value: c,
                    script_pubkey: change_script.clone(),
                });
            }
            Transaction {
                version: 2,
                inputs: inputs
                    .iter()
                    .map(|u| TxIn {
                        prevout: u.outpoint.clone(),
                        script_sig: vec![],
                        sequence: 0xffff_fffd,
                    })
                    .collect(),
                outputs,
                witnesses: inputs
                    .iter()
                    .map(|_| vec![vec![0u8; 72], vec![0u8; 33]])
                    .collect(),
                lock_time: 0,
            }
        };
        let fee_for = |tx: &Transaction| ((tx.vsize() as i64) * rate + 999) / 1000;
        let mut chosen: Vec<&Coin> = Vec::new();
        let mut total = 0;
        let mut plan = None;
        for c in &coins {
            chosen.push(c);
            total += c.value;
            let fee = fee_for(&build(&chosen, Some(0)));
            if total >= amount + fee {
                let change = total - amount - fee;
                plan = Some(if change >= DUST { Some(change) } else { None });
                break;
            }
        }
        let Some(change) = plan else {
            let available: i64 = coins.iter().map(|c| c.value).sum();
            let mut msg = format!(
                "fonds insuffisants : {} disponible(s) pour {} plus les frais",
                format_amount(available),
                format_amount(amount)
            );
            if maturing > 0 {
                msg += &format!(
                    " ; {} en maturation (récompenses de moins de {} confirmations)",
                    format_amount(maturing),
                    params::COINBASE_MATURITY
                );
            }
            return Err(msg);
        };
        let mut tx = build(&chosen, change);
        self.sign(&mut tx, &chosen);
        Ok(Draft {
            tx,
            amount,
            fee: total - amount - change.unwrap_or(0),
            change: change.unwrap_or(0),
            base: self.key_counts(),
            after: if change.is_some() {
                after
            } else {
                self.clone()
            },
        })
    }

    /// Enregistre la clé de la monnaie rendue : à faire avant `broadcast`. Refusé si le
    /// portefeuille a changé depuis `prepare` : cette clé a pu servir, ou une autre être ajoutée.
    pub fn keep_change(&mut self, path: &Path, draft: &Draft) -> Result<(), String> {
        if self.key_counts() != draft.base {
            return Err("le portefeuille a changé entre-temps : recommencez l'envoi".into());
        }
        if draft.change > 0 {
            draft.after.save(path)?;
            *self = draft.after.clone();
        }
        Ok(())
    }
}

/// Donne la transaction au nœud, qui la transmet aux autres ; renvoie son txid.
pub fn broadcast(rpc: &dyn NodeRpc, tx: &Transaction) -> Result<String, String> {
    let txid = rpc.call("sendrawtransaction", json!([to_hex(&tx.serialize(true))]))?;
    let expected = internal_to_hex(&tx.txid());
    match txid.as_str() {
        Some(t) if t == expected => Ok(expected),
        _ => Err(format!("réponse inattendue du nœud : {txid}")),
    }
}

/// Commandes `wallet new | address | balance | send ADRESSE MONTANT` ; renvoie le texte à
/// afficher (jamais une clé privée).
pub fn run_command(
    args: &[&str],
    path: &Path,
    network: &str,
    rpc: Option<&dyn NodeRpc>,
) -> Result<String, String> {
    let need_rpc = || rpc.ok_or_else(|| "nœud injoignable (--rpc)".to_string());
    match args {
        ["new"] => {
            create_wallet(path, network)?;
            Ok(format!(
                "portefeuille créé : {}\n\
                 Sauvegardez ce fichier maintenant : il contient les {KEYPOOL_SIZE} prochaines adresses et monnaies rendues.\n",
                path.display()
            ))
        }
        ["address"] => {
            let mut w = Wallet::load(path, network)?;
            let addr = w.new_address(path)?;
            let mut out = format!("{addr}\n");
            if w.keypool_empty() {
                out +=
                    "attention : réserve de clés épuisée, refaites une sauvegarde de wallet.json\n";
            }
            Ok(out)
        }
        ["balance"] => {
            let b = Wallet::load(path, network)?.balance(need_rpc()?)?;
            Ok(format!(
                "disponible    : {}\nen maturation : {}\n",
                format_amount(b.available),
                format_amount(b.maturing)
            ))
        }
        ["send", dest, amount, rest @ ..] => {
            let amount = parse_amount(amount)?;
            let fee_rate = match rest {
                [] => None,
                ["--fee-rate", n] => Some(
                    n.parse::<i64>()
                        .ok()
                        .filter(|n| (1..=100_000).contains(n))
                        .ok_or("--fee-rate attend un nombre entier d'unités par vB (1 ou plus)")?
                        * 1000,
                ),
                _ => return Err(USAGE.into()),
            };
            let mut w = Wallet::load(path, network)?;
            Ok(format!(
                "envoyé, txid {}\n",
                w.send(path, need_rpc()?, dest, amount, fee_rate)?
            ))
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::COIN;
    use serde_json::{json, Value};
    use std::cell::RefCell;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("monnaie-wallet-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Faux nœud : sert `unspent` et enregistre les transactions envoyées.
    struct MockNode {
        unspent: Value,
        sent: RefCell<Vec<String>>,
    }

    /// Le même, avec un mempool plein qui demande `rate` unités par millier de vB.
    struct BusyNode(MockNode, i64);

    impl NodeRpc for BusyNode {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "getmempoolinfo" => Ok(json!({"loaded": true, "size": 9, "minrate": self.1})),
                _ => self.0.call(method, params),
            }
        }
    }

    impl NodeRpc for MockNode {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "listunspent" => Ok(self.unspent.clone()),
                "sendrawtransaction" => {
                    let hex = params[0].as_str().unwrap().to_string();
                    let tx =
                        Transaction::from_bytes(&crate::mining::from_hex(&hex).unwrap()).unwrap();
                    self.sent.borrow_mut().push(hex);
                    Ok(json!(crate::header::internal_to_hex(&tx.txid())))
                }
                "getmempoolinfo" => Ok(json!({"loaded": true, "size": 0})), // ancien nœud
                "getblockchaininfo" => Ok(json!({"blocks": 200, "chain": "regtest"})),
                m => Err(format!("méthode inattendue {m}")),
            }
        }
    }

    fn coin(w: &Wallet, key: usize, value: i64, coinbase: bool, confirmations: u32) -> Value {
        json!({
            "txid": "11".repeat(32),
            "vout": key as u32,
            "value": value,
            "height": 201 - confirmations,
            "coinbase": coinbase,
            "confirmations": confirmations,
            "spendable": !coinbase || confirmations >= 100,
            "script": crate::mining::to_hex(&w.script(key)),
        })
    }

    #[test]
    fn signed_tx_verifies() {
        let w = Wallet::from_secrets("regtest", vec![[7u8; 32]]).unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, 0, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        let dir = temp_dir("verify");
        let mut w = w;
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let txid = w
            .send(&dir.join("wallet.json"), &mock, &dest, COIN, None)
            .unwrap();
        let sent = mock.sent.borrow();
        assert_eq!(sent.len(), 1);
        let tx = Transaction::from_bytes(&crate::mining::from_hex(&sent[0]).unwrap()).unwrap();
        assert_eq!(crate::header::internal_to_hex(&tx.txid()), txid);
        assert_eq!(
            crate::script::verify_input(
                &tx,
                0,
                &w.script(0),
                5 * COIN,
                crate::script::CONSENSUS_FLAGS
            ),
            Ok(())
        );
        // Destination, monnaie rendue sur une nouvelle clé du portefeuille, frais > 0.
        assert_eq!(tx.outputs[0].value, COIN);
        assert_eq!(
            tx.outputs[0].script_pubkey,
            crate::address::p2wpkh_script(&[9u8; 20])
        );
        assert_eq!(tx.outputs[1].script_pubkey, w.script(1));
        let fee = 5 * COIN - tx.outputs.iter().map(|o| o.value).sum::<i64>();
        assert!(fee >= tx.vsize() as i64 && fee < 1_000, "{fee}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_amount_rules() {
        assert_eq!(parse_amount("1.5"), Ok(150_000_000));
        assert_eq!(parse_amount("0.00000001"), Ok(1));
        assert_eq!(parse_amount("42"), Ok(42 * COIN));
        for bad in [
            "1.000000001",
            "-1",
            "abc",
            "",
            "0",
            "1.",
            ".5x",
            "300000000",
        ] {
            assert!(parse_amount(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn insufficient_funds() {
        let mut w = Wallet::from_secrets("regtest", vec![[3u8; 32]]).unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, 0, COIN, false, 5)]),
            sent: RefCell::new(vec![]),
        };
        let dir = temp_dir("insufficient");
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let err = w
            .send(&dir.join("wallet.json"), &mock, &dest, COIN, None)
            .unwrap_err();
        assert!(err.contains("fonds insuffisants"), "{err}");
        assert!(mock.sent.borrow().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn immature_coinbase_not_spent() {
        let mut w = Wallet::from_secrets("regtest", vec![[4u8; 32]]).unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, 0, 50 * COIN, true, 10)]),
            sent: RefCell::new(vec![]),
        };
        let dir = temp_dir("immature");
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let err = w
            .send(&dir.join("wallet.json"), &mock, &dest, COIN, None)
            .unwrap_err();
        assert!(err.contains("maturation"), "{err}");
        assert!(mock.sent.borrow().is_empty());
        let b = w.balance(&mock).unwrap();
        assert_eq!((b.available, b.maturing), (0, 50 * COIN));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_never_overwrites() {
        let dir = temp_dir("new");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(create_wallet(&path, "regtest").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perm");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_corrupt_wallet() {
        let dir = temp_dir("corrupt");
        let path = dir.join("wallet.json");
        let err = Wallet::load(&path, "regtest").unwrap_err();
        assert!(
            err.contains("aucun portefeuille, lancez wallet new"),
            "{err}"
        );
        std::fs::write(&path, b"{pas du json").unwrap();
        assert!(Wallet::load(&path, "regtest").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{pas du json");
        create_wallet(&dir.join("main.json"), "main").unwrap();
        let err = Wallet::load(&dir.join("main.json"), "regtest").unwrap_err();
        assert!(err.contains("réseau"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_never_printed() {
        let dir = temp_dir("secret");
        let path = dir.join("wallet.json");
        let mut out = String::new();
        out += &run_command(&["new"], &path, "regtest", None).unwrap();
        out += &run_command(&["address"], &path, "regtest", None).unwrap();
        let w = Wallet::load(&path, "regtest").unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, 0, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        out += &run_command(&["balance"], &path, "regtest", Some(&mock)).unwrap();
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        out += &run_command(&["send", &dest, "1"], &path, "regtest", Some(&mock)).unwrap();
        for secret in &w.secrets_hex() {
            assert!(!out.contains(secret.as_str()), "secret affiché");
        }
        assert!(out.contains("disponible"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_taken_at_creation_covers_addresses_and_change() {
        let dir = temp_dir("backup");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        // Sauvegarde faite juste après `wallet new`.
        let backup = Wallet::load(&path, "regtest").unwrap().secrets_hex();
        assert!(backup.len() >= KEYPOOL_SIZE);
        let mut w = Wallet::load(&path, "regtest").unwrap();
        let a0 = w.new_address(&path).unwrap();
        let _a1 = w.new_address(&path).unwrap();
        assert_ne!(a0, _a1);
        let mock = MockNode {
            unspent: json!([coin(&w, 0, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        w.send(&path, &mock, &dest, COIN, None).unwrap();
        let tx = Transaction::from_bytes(&crate::mining::from_hex(&mock.sent.borrow()[0]).unwrap())
            .unwrap();
        // La monnaie rendue va à une clé déjà présente dans la sauvegarde.
        let restored = Wallet::load(&path, "regtest").unwrap();
        assert_eq!(restored.secrets_hex(), backup);
        let change = &tx.outputs[1].script_pubkey;
        assert!((0..backup.len()).any(|i| restored.script(i) == *change));
        // Les adresses déjà données ne reviennent pas.
        let mut again = Wallet::load(&path, "regtest").unwrap();
        let next = again.new_address(&path).unwrap();
        assert_ne!(next, a0);
        assert_ne!(next, _a1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftover_tmp_file_cannot_widen_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("tmpperm");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        // Reste d'un ancien enregistrement interrompu, lisible par tous.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, b"x").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();
        Wallet::load(&path, "regtest")
            .unwrap()
            .new_address(&path)
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fee_follows_the_mempool_and_can_be_chosen() {
        let dir = temp_dir("feerate");
        let path = dir.join("wallet.json");
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        // Unités par millier de vB payées pour un envoi, ou l'erreur.
        let paid = |rate: i64, extra: &[&str]| -> Result<i64, String> {
            let _ = std::fs::remove_file(&path);
            create_wallet(&path, "regtest").unwrap();
            let w = Wallet::load(&path, "regtest").unwrap();
            let node = BusyNode(
                MockNode {
                    unspent: json!([coin(&w, 0, 5 * COIN, false, 3)]),
                    sent: RefCell::new(vec![]),
                },
                rate,
            );
            let mut args = vec!["send", &dest, "1"];
            args.extend(extra);
            run_command(&args, &path, "regtest", Some(&node))?;
            let hex = node.0.sent.borrow()[0].clone();
            let tx = Transaction::from_bytes(&crate::mining::from_hex(&hex).unwrap()).unwrap();
            let out: i64 = tx.outputs.iter().map(|o| o.value).sum();
            Ok((5 * COIN - out) * 1_000 / tx.vsize() as i64)
        };
        let near = |r: Result<i64, String>, want: i64| {
            let r = r.unwrap();
            assert!(r >= want && r < want + want / 10, "{r} pour {want}");
        };
        near(paid(1_000, &[]), 1_000);
        // Mempool plein : un quart de plus que le minimum du moment.
        near(paid(8_000, &[]), 10_000);
        near(paid(1_000, &["--fee-rate", "20"]), 20_000);
        assert!(
            paid(8_000, &["--fee-rate", "2"]).is_err(),
            "refusé par le nœud"
        );
        // Frais anormaux : jamais payés sans un choix explicite.
        let e = paid(500_000, &[]).unwrap_err();
        assert!(e.contains("--fee-rate"), "{e}");
        near(paid(500_000, &["--fee-rate", "600"]), 600_000);
        assert!(paid(1_000, &["--fee-rate", "0"]).is_err());
        assert!(paid(1_000, &["--fee-rate", "x"]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn draft_shows_the_fee_and_changes_nothing_until_kept() {
        let dir = temp_dir("draft");
        let path = dir.join("wallet.json");
        create_wallet(&path, "main").unwrap();
        let mut w = Wallet::load(&path, "main").unwrap();
        w.new_address(&path).unwrap();
        let script = to_hex(&w.script(0));
        let coin = |n: u8, value: i64| {
            json!({"txid": format!("{n:02x}").repeat(32), "vout": 0, "value": value,
                "spendable": true, "script": script, "height": 7, "confirmations": 3})
        };
        let node = MockNode {
            unspent: json!([coin(1, 5 * COIN), coin(2, 2 * COIN)]),
            sent: RefCell::new(vec![]),
        };
        let dest = w.address(50);
        let saved = std::fs::read(&path).unwrap();
        let d = w.prepare(&node, &dest, COIN, None, &|_| false).unwrap();
        assert_eq!(d.amount + d.fee + d.change, 5 * COIN);
        assert!(d.fee > 0);
        assert_eq!(
            d.tx.outputs.iter().map(|o| o.value).sum::<i64>(),
            5 * COIN - d.fee
        );
        assert!(node.sent.borrow().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        // Pièce déjà prise par un envoi en attente : l'autre sert.
        let taken = d.tx.inputs[0].prevout.clone();
        let d2 = w
            .prepare(&node, &dest, COIN, None, &|o| *o == taken)
            .unwrap();
        assert_eq!(d2.amount + d2.fee + d2.change, 2 * COIN);

        // Une adresse donnée entre-temps : la monnaie n'irait plus sur une clé neuve.
        w.new_address(&path).unwrap();
        assert!(w.keep_change(&path, &d).is_err());
        let d = w.prepare(&node, &dest, COIN, None, &|_| false).unwrap();
        w.keep_change(&path, &d).unwrap();
        assert_eq!(Wallet::load(&path, "main").unwrap().key_counts(), (3, 100));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
