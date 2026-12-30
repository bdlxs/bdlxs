//! Portefeuille : clés P2WPKH dans `<datadir>/wallet.json` (mode 600), solde et envoi par le RPC
//! local du nœud. Avec un mot de passe (`walletlock`), seul l'envoi le demande.

use crate::address::{p2wpkh_address, p2wpkh_script, script_from_address};
use crate::header::{hex_to_internal, internal_to_hex};
use crate::lang::tr;
use crate::mempool::{dust_threshold, DEFAULT_MIN_RELAY_FEE_PER_KB, MAX_STANDARD_TX_WEIGHT};
use crate::mining::to_hex;
use crate::params::{self, COIN};
use crate::rpc_client::RpcClient;
use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
use crate::walletlock::{check_new_password, random, Lock, Password};
use crate::words::{self, Entropy};
use ripemd::Ripemd160;
use secp256k1::{Message, PublicKey, Secp256k1, SecretKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use zeroize::Zeroizing;

/// Sortie de monnaie plus petite que ce seuil : laissée en frais (poussière P2WPKH).
const DUST: i64 = 294;
const USAGE: &str =
    "usage : monnaie wallet new|address|balance|password|words|move|restore|search|send ADRESSE MONTANT [--fee-rate UNITÉS_PAR_VB]";
/// Taux au-delà duquel des frais ne sont jamais payés sans avoir été demandés.
const MAX_AUTO_FEE_RATE: i64 = 100 * DEFAULT_MIN_RELAY_FEE_PER_KB;
const SIGHASH_ALL: u32 = 1;
/// Clés tirées d'avance par `wallet new` : une sauvegarde faite à la création couvre les
/// `KEYPOOL_SIZE` premières adresses et monnaies rendues.
pub const KEYPOOL_SIZE: usize = 100;
/// Avec un mot de passe, la réserve est complétée lors d'un envoi s'il en reste moins.
const REFILL_BELOW: usize = 20;
/// Restauration : clés sans pièce cherchées après la dernière trouvée, puis clés gardées en réserve.
const RESTORE_GAP: usize = 5_000;
const RESTORE_KEPT: usize = 1_000;
const CHANGE_KEPT: usize = 100;
/// La même recherche, demandée par l'utilisateur.
const SEARCH_GAP: usize = if cfg!(test) { 8_000 } else { 50_000 };

/// Refus net du nœud (`sendrawtransaction`), par opposition à une réponse perdue. Ce texte passe
/// d'une version à l'autre : ne pas le changer.
pub const REFUSED: &str = "transaction refusée";
const CHANGED: &str =
    "un autre programme a modifié le portefeuille entre-temps : rien n'a été enregistré, recommencez";
const NEW_KEYS: &str =
    "attention : de nouvelles clés ont été ajoutées, vos sauvegardes ne les ont \
                        pas. Refaites une sauvegarde de wallet.json\n";

/// Accès au RPC du nœud (réel ou simulé en test).
pub trait NodeRpc {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

impl NodeRpc for RpcClient {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        RpcClient::call(self, method, params)
    }
}

/// Refuse un nœud qui ne montrerait pas toutes les pièces.
fn node_knows_all(rpc: &dyn NodeRpc, network: &str) -> Result<(), String> {
    // Un nœud vide, en retard, seul ou d'un autre réseau ne montre pas toutes les pièces.
    let info = rpc.call("getblockchaininfo", json!([]))?;
    if info["chain"] != network {
        return Err("le nœud suit un autre réseau".into());
    }
    let alone = || Ok::<_, String>(rpc.call("getconnectioncount", json!([]))?.as_u64() == Some(0));
    if info["initialblockdownload"] == true
        || info["blocks"].as_u64().unwrap_or(0) == 0
        || (network != "regtest" && alone()?)
    {
        return Err(
            "le nœud n'a pas fini de rattraper la chaîne, ou n'est relié à aucun autre : attendez, \
             puis recommencez"
                .into(),
        );
    }
    Ok(())
}

#[derive(Clone)]
pub struct Wallet {
    network: String,
    public: Vec<PublicKey>,
    /// Dans le même ordre ; vide tant que le mot de passe n'est pas donné.
    keys: Vec<SecretKey>,
    /// Clés surveillées ou déjà données ; les suivantes forment la réserve.
    used: usize,
    /// Les premières : réserves anciennes et clés de chaîne 1, surveillées sans être données.
    retired: usize,
    /// `used` au dernier chiffrement, que le mot de passe protège : `used` ne peut pas être moindre.
    sealed_used: usize,
    /// Fichier de la version 2 : `retired` et `sealed_used` n'y étaient pas protégés.
    unbound: bool,
    lock: Option<Lock>,
    /// Début des clés de chaîne 0, tirées des 24 mots dans l'ordre.
    words_from: Option<usize>,
    /// Les 24 mots ; absents tant que le mot de passe n'est pas donné.
    entropy: Option<Entropy>,
    /// Empreinte du fichier lu ou écrit en dernier (aucune : pas de fichier) : une version que ce
    /// programme n'a pas lue n'est jamais écrasée.
    on_disk: Option<[u8; 32]>,
}

/// N'affiche jamais les clés privées.
impl std::fmt::Debug for Wallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Wallet {{ network: {}, keys: {} }}",
            self.network,
            self.public.len()
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Balance {
    pub available: i64,
    pub maturing: i64,
    /// Part de `available` dont le bloc peut encore être remplacé (attaque à 51 %).
    pub recent: i64,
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
    /// Son bloc ne peut plus être remplacé ; `None` si le nœud ne le dit pas.
    pub is_final: Option<bool>,
    /// Indice de sa clé (voir `Wallet::address`).
    pub key: usize,
}

/// Envoi à montrer avant de le signer (`Wallet::finish`) puis de le diffuser.
pub struct Draft {
    pub tx: Transaction,
    inputs: Vec<Coin>,
    pub amount: i64,
    pub fee: i64,
    /// Monnaie rendue au portefeuille.
    pub change: i64,
    /// Clés du portefeuille quand l'envoi a été préparé, puis une fois envoyé.
    base: (usize, String),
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
    loop {
        let b: [u8; 32] = random()?;
        if let Ok(k) = SecretKey::from_slice(&b) {
            return Ok(k);
        }
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn hash160(data: &[u8]) -> [u8; 20] {
    Ripemd160::digest(Sha256::digest(data)).into()
}

/// Réserve le portefeuille à ce programme (fenêtre ou ligne de commande), le temps d'une écriture.
fn lock_file(path: &Path) -> Result<std::fs::File, String> {
    let path = path.with_extension("json.lock");
    let err = |e: std::io::Error| format!("{} : {e}", path.display());
    let f = std::fs::File::create(&path).map_err(err)?;
    for _ in 0..100 {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(err(e)),
        }
    }
    Err("portefeuille occupé par un autre programme : réessayez".into())
}

/// Inscrit un nom de fichier neuf ou remplacé sur le disque, en cas de coupure de courant. Le
/// fichier est déjà en place : un échec ne doit pas passer pour une écriture manquée.
fn sync_dir(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
}

/// Écrit `content` dans `path` en mode 600, par un fichier temporaire renommé (jamais à moitié écrit).
pub fn write_private(path: &Path, content: &[u8], create_new: bool) -> Result<(), String> {
    let open = |p: &Path, new: bool| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true);
        // Sous Windows, le dossier de l'utilisateur est déjà fermé aux autres comptes.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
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
        if let Err(e) = f.write_all(content).and_then(|_| f.sync_all()) {
            // Créé à l'instant : coupé, il passerait pour un portefeuille.
            let _ = std::fs::remove_file(path);
            return Err(format!("{} : {e}", path.display()));
        }
        sync_dir(path);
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
    std::fs::rename(&tmp, path).map_err(|e| format!("{} : {e}", path.display()))?;
    sync_dir(path);
    Ok(())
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
        let mut w = Wallet {
            network: network.to_string(),
            public: Vec::new(),
            keys: Vec::new(),
            used: secrets.len(),
            retired: 0,
            sealed_used: 0,
            unbound: false,
            lock: None,
            words_from: None,
            entropy: None,
            on_disk: None,
        };
        w.add_keys(keys);
        Ok(w)
    }

    fn add_keys(&mut self, keys: Vec<SecretKey>) {
        let secp = Secp256k1::signing_only();
        let public = keys.iter().map(|k| PublicKey::from_secret_key(&secp, k));
        self.public.extend(public);
        self.keys.extend(keys);
    }

    pub fn load(path: &Path, network: &str) -> Result<Wallet, String> {
        let raw = match std::fs::read(path) {
            Ok(r) => Zeroizing::new(r),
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
        let mut w = Self::parse(&v, network).map_err(|e| format!("{} : {e}", path.display()))?;
        w.on_disk = Some(sha256(&raw));
        Ok(w)
    }

    fn parse(v: &Value, network: &str) -> Result<Wallet, String> {
        if ![1, 2, 3, 4].iter().any(|n| v["version"] == *n) {
            return Err("version de portefeuille inconnue".into());
        }
        let found = v["network"].as_str().unwrap_or("?");
        if found != network {
            return Err(format!("portefeuille du réseau {found}, pas {network}"));
        }
        let hex = |v: &Value| v.as_str().and_then(crate::mining::from_hex);
        if v["version"] != 1 {
            let mut public = Vec::new();
            for k in v["public"].as_array().ok_or("liste de clés absente")? {
                let k = hex(k).and_then(|b| PublicKey::from_slice(&b).ok());
                public.push(k.ok_or("clé publique illisible")?);
            }
            let number = |name: &str| v[name].as_u64().map(|n| n as usize);
            let used = number("used").filter(|n| *n <= public.len());
            let used = used.ok_or("nombre de clés invalide")?;
            let unbound = v["version"] == 2;
            let sealed = if unbound {
                Some(used)
            } else {
                number("sealed_used")
            };
            let sealed = sealed.filter(|n| *n <= used);
            let sealed_used = sealed.ok_or("nombre de clés invalide")?;
            let words_from = match v["version"] == 4 {
                true => Some(
                    number("words_from")
                        .filter(|n| *n <= public.len())
                        .ok_or("nombre de clés invalide")?,
                ),
                false => None,
            };
            let retired = number("retired").filter(|n| *n <= sealed_used);
            return Ok(Wallet {
                network: network.to_string(),
                public,
                keys: Vec::new(),
                used,
                retired: retired.ok_or("nombre de clés invalide")?,
                sealed_used,
                unbound,
                lock: Some(Lock::from_json(&v["lock"]).ok_or("protection illisible")?),
                words_from,
                entropy: None,
                on_disk: None,
            });
        }
        let mut secrets = Vec::new();
        for k in v["keys"].as_array().ok_or("liste de clés absente")? {
            let bytes = hex(&k["secret"])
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

    /// Un mot de passe protège les clés privées.
    pub fn has_password(&self) -> bool {
        self.lock.is_some()
    }

    /// Il n'a pas encore été donné : ni envoi ni nouvelle clé.
    pub fn is_locked(&self) -> bool {
        self.lock.as_ref().is_some_and(|l| !l.is_open())
    }

    /// Ce que le chiffrement lie aux clés privées : une adresse changée dans le fichier, ou un
    /// compteur qui ferait resservir une ancienne clé, se voit.
    fn public_bytes(&self) -> Vec<u8> {
        let mut out = self.network.as_bytes().to_vec();
        if !self.unbound {
            out.extend_from_slice(b"\0v3");
            for n in [self.retired, self.sealed_used, self.public.len()] {
                out.extend_from_slice(&(n as u64).to_le_bytes());
            }
        }
        if let Some(n) = self.words_from {
            out.extend_from_slice(b"\0v4");
            out.extend_from_slice(&(n as u64).to_le_bytes());
        }
        for k in &self.public {
            out.extend_from_slice(&k.serialize());
        }
        out
    }

    /// Donne le mot de passe. Sans effet si le portefeuille n'est pas verrouillé.
    pub fn unlock(&mut self, password: &str) -> Result<(), String> {
        if !self.is_locked() {
            return Ok(());
        }
        let public = self.public_bytes();
        let raw = self.lock.as_mut().unwrap().open(password, &public)?;
        let (entropy, raw) = raw.split_at(if self.words_from.is_some() { 32 } else { 0 });
        let secp = Secp256k1::signing_only();
        let mut keys = Vec::with_capacity(self.public.len());
        for (b, public) in raw.chunks(32).zip(&self.public) {
            let k = SecretKey::from_slice(b).map_err(|_| "clé privée invalide")?;
            if PublicKey::from_secret_key(&secp, &k) != *public {
                return Err("clés du portefeuille incohérentes".into());
            }
            keys.push(k);
        }
        if raw.len() != 32 * self.public.len() {
            return Err("clés du portefeuille incohérentes".into());
        }
        if let Some(from) = self.words_from {
            let entropy: Entropy = Zeroizing::new(entropy.try_into().expect("32 octets"));
            // Des clés que les mots ne redonneraient pas seraient perdues sans qu'on le sache.
            if words::keys(&entropy, &self.network, 0, 0..keys.len() - from)? != keys[from..] {
                return Err("clés du portefeuille incohérentes avec les 24 mots".into());
            }
            self.entropy = Some(entropy);
        }
        self.keys = keys;
        Ok(())
    }

    /// Tire 24 mots neufs, à montrer puis à donner à `add_words`.
    pub fn new_words() -> Result<Entropy, String> {
        Ok(Zeroizing::new(random()?))
    }

    /// Les prochaines clés viendront de ces mots. Celles d'avant restent là, sans être couvertes : la
    /// réserve ancienne n'est plus jamais donnée.
    pub fn add_words(&mut self, path: &Path, entropy: Entropy) -> Result<(), String> {
        if self.words_from.is_some() {
            return Err("ce portefeuille a déjà ses 24 mots".into());
        }
        if !self.has_password() {
            return Err("mettez d'abord un mot de passe : il protège aussi les 24 mots".into());
        }
        if self.is_locked() {
            return Err("portefeuille verrouillé : mot de passe attendu".into());
        }
        let mut next = self.clone();
        let unused = next.keys.len() - next.used;
        next.keys.rotate_left(next.used);
        next.public.rotate_left(next.used);
        next.retired += unused;
        next.used = next.keys.len();
        next.words_from = Some(next.used);
        next.entropy = Some(entropy);
        next.refill()?;
        next.save(path)?;
        *self = next;
        Ok(())
    }

    /// Portefeuille refait depuis ses 24 mots : cherche ses pièces dans la chaîne, puis l'enregistre.
    /// N'écrase jamais un fichier.
    pub fn restore(
        path: &Path,
        network: &str,
        entropy: Entropy,
        password: &str,
        rpc: &dyn NodeRpc,
    ) -> Result<Wallet, String> {
        if path.exists() {
            return Err(format!(
                "{} existe déjà : portefeuille conservé",
                path.display()
            ));
        }
        let mut w = Self::rebuild(network, entropy, password, rpc, RESTORE_GAP, RESTORE_KEPT)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))?;
        }
        w.save(path)?;
        Ok(w)
    }

    /// Comme `restore`, sans fichier : l'appelant garde `to_text`.
    pub fn rebuild(
        network: &str,
        entropy: Entropy,
        password: &str,
        rpc: &dyn NodeRpc,
        gap: usize,
        kept: usize,
    ) -> Result<Wallet, String> {
        check_new_password(password)?;
        node_knows_all(rpc, network)?;
        let mut w = Self::empty_with_words(network, entropy)?;
        w.search(rpc, gap, kept)?;
        w.lock = Some(Lock::new(password)?);
        Ok(w)
    }

    /// Portefeuille neuf tiré de 24 mots neufs, avec une première adresse, sans fichier.
    pub fn from_new_words(
        network: &str,
        entropy: Entropy,
        password: &str,
    ) -> Result<Wallet, String> {
        let mut w = Self::empty_with_words(network, entropy)?;
        w.lock = Some(Lock::new(password)?);
        w.refill()?;
        w.take_key()?;
        Ok(w)
    }

    fn empty_with_words(network: &str, entropy: Entropy) -> Result<Wallet, String> {
        let mut w = Wallet::from_secrets(network, vec![])?;
        w.words_from = Some(0);
        w.entropy = Some(entropy);
        Ok(w)
    }

    /// Le contenu d'un fichier, sans fichier.
    pub fn from_text(text: &str, network: &str) -> Result<Wallet, String> {
        let v = serde_json::from_str(text).map_err(|_| "Portefeuille illisible".to_string())?;
        Self::parse(&v, network)
    }

    /// Avance dans la suite des mots jusqu'à `gap` clés sans pièce de suite (une adresse vidée ne se
    /// voit plus), et garde `ahead` clés d'avance. Rend le nombre de pièces trouvées au-delà des clés connues.
    fn search(&mut self, rpc: &dyn NodeRpc, gap: usize, ahead: usize) -> Result<usize, String> {
        let known = self.public.len();
        let mut found = 0;
        let mut empty = 0;
        while empty < gap {
            let from = self.public.len();
            self.add_word_keys(KEYPOOL_SIZE)?;
            let coins = self.coins_from(rpc, from)?;
            found += coins.len();
            match coins.iter().map(|c| c.key).max() {
                Some(last) => {
                    self.used = last + 1;
                    empty = self.public.len() - self.used;
                }
                None => empty += KEYPOOL_SIZE,
            }
        }
        let kept = known.max(self.used + ahead);
        self.public.truncate(kept);
        self.keys.truncate(kept);
        Ok(found + self.search_change(rpc, gap)?)
    }

    fn search_change(&mut self, rpc: &dyn NodeRpc, gap: usize) -> Result<usize, String> {
        let entropy = self.entropy.as_ref().ok_or("portefeuille verrouillé")?;
        let known: HashSet<_> = self.public.iter().copied().collect();
        let secp = Secp256k1::signing_only();
        let public_key = |key: &SecretKey| PublicKey::from_secret_key(&secp, key);
        let (mut from, mut seen, mut found, mut end) = (0, 0, 0, 0);
        while from < seen + gap {
            let keys = words::keys(entropy, &self.network, 1, from..from + KEYPOOL_SIZE)?;
            let public: Vec<_> = keys.iter().map(public_key).collect();
            // Repart au-delà des clés déjà surveillées, même si leurs pièces ont été dépensées.
            if let Some(last) = public.iter().rposition(|key| known.contains(key)) {
                seen = from + last + 1;
            }
            for coin in Self::coins_for(rpc, &public, from)? {
                seen = seen.max(coin.key + 1);
                if !known.contains(&public[coin.key - from]) {
                    found += 1;
                    end = end.max(coin.key + 1);
                }
            }
            from += KEYPOOL_SIZE;
        }
        if found > 0 {
            let keys = words::keys(entropy, &self.network, 1, 0..end + CHANGE_KEPT)?;
            let (public, keys): (Vec<_>, Vec<_>) = keys
                .into_iter()
                .map(|key| (public_key(&key), key))
                .filter(|(public, _)| !known.contains(public))
                .unzip();
            let n = keys.len();
            self.keys.splice(..0, keys);
            self.public.splice(..0, public);
            self.retired += n;
            self.used += n;
            self.sealed_used += n;
            *self.words_from.as_mut().expect("24 mots") += n;
        }
        Ok(found)
    }

    /// Cherche des pièces bien plus loin dans la suite des 24 mots (après des milliers d'envois).
    pub fn search_more(&mut self, path: &Path, rpc: &dyn NodeRpc) -> Result<usize, String> {
        node_knows_all(rpc, &self.network)?;
        let mut next = self.clone();
        let found = next.search(rpc, SEARCH_GAP, RESTORE_KEPT)?;
        if found > 0 {
            next.save(path)?;
            *self = next;
        }
        Ok(found)
    }

    /// Les 24 mots, une fois le mot de passe donné.
    pub fn words(&self) -> Option<Zeroizing<String>> {
        self.entropy.as_ref().map(words::phrase)
    }

    pub fn has_words(&self) -> bool {
        self.words_from.is_some()
    }

    /// La clé appartient à la chaîne 0 tirée des 24 mots.
    pub fn in_words(&self, key: usize) -> bool {
        self.words_from.is_some_and(|n| key >= n)
    }

    /// Toutes les adresses données viennent des mots : ils suffisent, même pour un paiement à venir.
    pub fn words_cover_all(&self) -> bool {
        self.words_from.is_some_and(|n| self.retired >= n)
    }

    fn add_word_keys(&mut self, count: usize) -> Result<(), String> {
        let from = self.words_from.ok_or("pas de 24 mots")?;
        let entropy = self.entropy.as_ref().ok_or("portefeuille verrouillé")?;
        let next = self.public.len() - from;
        let keys = words::keys(entropy, &self.network, 0, next..next + count)?;
        self.add_keys(keys);
        Ok(())
    }

    /// Met ou change le mot de passe (l'actuel doit avoir été donné). La première fois, une réserve
    /// neuve remplace celle que d'anciennes sauvegardes contiennent en clair ; toutes les anciennes
    /// clés restent là.
    pub fn set_password(&mut self, path: &Path, password: &str) -> Result<(), String> {
        check_new_password(password)?;
        if self.is_locked() {
            return Err("portefeuille verrouillé : mot de passe actuel attendu".into());
        }
        let mut next = self.clone();
        if next.lock.is_none() {
            let unused = next.keys.len() - next.used;
            next.keys.rotate_left(next.used);
            next.public.rotate_left(next.used);
            next.retired = unused;
            next.used = next.keys.len();
            next.refill()?;
        }
        next.lock = Some(Lock::new(password)?);
        let content = next.to_text()?;
        // Relu comme au prochain lancement : l'ancien fichier n'est remplacé que si tout y est.
        let v = serde_json::from_str(&content).map_err(|e| e.to_string())?;
        let mut check = Wallet::parse(&v, &next.network)?;
        check.unlock(password)?;
        if check.keys != next.keys
            || check.entropy != next.entropy
            || !self.keys.iter().all(|k| check.keys.contains(k))
        {
            return Err("vérification échouée : portefeuille inchangé".into());
        }
        next.write(path, &content)?;
        *self = next;
        Ok(())
    }

    fn refill(&mut self) -> Result<(), String> {
        if self.words_from.is_some() {
            return self.add_word_keys(KEYPOOL_SIZE);
        }
        let keys = (0..KEYPOOL_SIZE).map(|_| random_key());
        self.add_keys(keys.collect::<Result<_, _>>()?);
        Ok(())
    }

    /// Prochaine clé de la réserve (de nouvelles clés aléatoires si elle est vide).
    fn take_key(&mut self) -> Result<usize, String> {
        if self.keypool_empty() {
            if self.is_locked() {
                return Err(
                    "réserve d'adresses vide : créez une nouvelle adresse avec le mot de passe"
                        .into(),
                );
            } else if self.has_password() {
                self.refill()?;
            } else {
                self.add_keys(vec![random_key()?]);
            }
        }
        self.used += 1;
        Ok(self.used - 1)
    }

    /// Réserve vide : les clés suivantes ne sont pas dans les sauvegardes déjà faites.
    pub fn keypool_empty(&self) -> bool {
        self.used >= self.public.len()
    }

    /// Clés surveillées ou données, puis clés en tout.
    pub fn key_counts(&self) -> (usize, usize) {
        (self.used, self.public.len())
    }

    /// Identifie les `n` premières clés et le mot de passe qui les protège (sans rien en révéler).
    /// Vide s'il n'y a pas autant de clés.
    pub fn fingerprint(&self, n: usize) -> String {
        let Some(keys) = self.public.get(..n) else {
            return String::new();
        };
        let mut data = self.lock.as_ref().map_or(vec![], |l| l.salt().to_vec());
        data.extend(keys.iter().flat_map(|k| k.serialize()));
        to_hex(&sha256(&data))
    }

    /// Clés des adresses données, à montrer.
    pub fn given(&self) -> std::ops::Range<usize> {
        self.retired..self.used
    }

    fn save(&mut self, path: &Path) -> Result<(), String> {
        let content = self.to_text()?;
        self.write(path, &content)
    }

    fn write(&mut self, path: &Path, content: &str) -> Result<(), String> {
        let _lock = lock_file(path)?;
        let current = match std::fs::read(path) {
            Ok(raw) => Some(sha256(&Zeroizing::new(raw))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{} : {e}", path.display())),
        };
        if current != self.on_disk {
            return Err(CHANGED.into());
        }
        write_private(path, content.as_bytes(), false)?;
        self.on_disk = Some(sha256(content.as_bytes()));
        Ok(())
    }

    /// Contenu du fichier ; les clés privées sont chiffrées de nouveau si elles sont connues.
    pub fn to_text(&mut self) -> Result<Zeroizing<String>, String> {
        if self.has_password() && !self.is_locked() {
            (self.sealed_used, self.unbound) = (self.used, false);
        }
        let bound = self.public_bytes();
        if let Some(lock) = &mut self.lock {
            if lock.is_open() {
                let mut secrets = Zeroizing::new(Vec::with_capacity(32 * (self.keys.len() + 1)));
                if self.words_from.is_some() {
                    let entropy = self.entropy.as_ref().ok_or("24 mots absents")?;
                    secrets.extend_from_slice(&entropy[..]);
                }
                for k in &self.keys {
                    secrets.extend_from_slice(&k.secret_bytes());
                }
                lock.seal(&secrets, &bound)?;
            }
            let public: Vec<String> = self.public.iter().map(|k| to_hex(&k.serialize())).collect();
            let mut v = json!({"version": if self.unbound { 2 } else { 3 },
                "network": self.network, "public": public, "sealed_used": self.sealed_used,
                "used": self.used, "retired": self.retired, "lock": lock.to_json()});
            if let Some(n) = self.words_from {
                v["version"] = json!(4);
                v["words_from"] = json!(n);
            }
            return Ok(Zeroizing::new(v.to_string()));
        }
        let keys: Vec<Value> = self
            .keys
            .iter()
            .map(|k| json!({"secret": to_hex(&k.secret_bytes())}))
            .collect();
        Ok(Zeroizing::new(
            json!({"version": 1, "network": self.network, "keys": keys, "used": self.used})
                .to_string(),
        ))
    }

    #[cfg(test)]
    pub fn secrets_hex(&self) -> Vec<String> {
        self.keys
            .iter()
            .map(|k| to_hex(&k.secret_bytes()))
            .collect()
    }

    fn pubkey_hash(&self, i: usize) -> [u8; 20] {
        hash160(&self.public[i].serialize())
    }

    pub fn script(&self, i: usize) -> Vec<u8> {
        p2wpkh_script(&self.pubkey_hash(i))
    }

    pub fn address(&self, i: usize) -> String {
        p2wpkh_address(&self.pubkey_hash(i))
    }

    /// Prochaine adresse, à enregistrer avant de la donner.
    pub fn next_address(&mut self) -> Result<String, String> {
        let i = self.take_key()?;
        Ok(self.address(i))
    }

    /// Ajoute une clé, l'enregistre, puis renvoie son adresse.
    pub fn new_address(&mut self, path: &Path) -> Result<String, String> {
        let address = self.next_address()?;
        self.save(path)?;
        Ok(address)
    }

    /// Pièces du portefeuille dans la chaîne.
    pub fn coins(&self, rpc: &dyn NodeRpc) -> Result<Vec<Coin>, String> {
        self.coins_from(rpc, 0)
    }

    /// Celles des clés à partir de `first`.
    fn coins_from(&self, rpc: &dyn NodeRpc, first: usize) -> Result<Vec<Coin>, String> {
        Self::coins_for(rpc, &self.public[first..], first)
    }

    fn coins_for(
        rpc: &dyn NodeRpc,
        public: &[PublicKey],
        first: usize,
    ) -> Result<Vec<Coin>, String> {
        let scripts: Vec<_> = public
            .iter()
            .map(|k| p2wpkh_script(&hash160(&k.serialize())))
            .collect();
        let mut coins = Vec::new();
        let limit = crate::mining::MAX_LISTUNSPENT_SCRIPTS;
        for (i, scripts) in scripts.chunks(limit).enumerate() {
            let chunk: Vec<_> = scripts.iter().map(|s| to_hex(s)).collect();
            let list = rpc.call("listunspent", json!([chunk]))?;
            for c in list.as_array().ok_or("réponse listunspent invalide")? {
                let value = c["value"].as_i64();
                let value = value.filter(|v| (0..=params::MAX_MONEY).contains(v));
                let value = value.ok_or("réponse du nœud : montant invalide")?;
                let script = c["script"]
                    .as_str()
                    .and_then(crate::mining::from_hex)
                    .unwrap_or_default();
                let Some(key) = scripts.iter().position(|s| *s == script) else {
                    continue;
                };
                let txid = c["txid"]
                    .as_str()
                    .filter(|t| t.len() == 64 && crate::mining::from_hex(t).is_some())
                    .ok_or("réponse du nœud : txid invalide")?;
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
                    is_final: c["final"].as_bool(),
                    key: first + i * limit + key,
                });
            }
        }
        Ok(coins)
    }

    pub fn balance(&self, rpc: &dyn NodeRpc) -> Result<Balance, String> {
        Ok(Self::balance_of(&self.coins(rpc)?))
    }

    fn balance_of(coins: &[Coin]) -> Balance {
        let sum = |spendable: bool| {
            let kept = coins.iter().filter(|c| c.spendable == spendable);
            kept.map(|c| c.value).sum()
        };
        let recent = coins
            .iter()
            .filter(|c| c.spendable && c.is_final == Some(false));
        Balance {
            available: sum(true),
            maturing: sum(false),
            recent: recent.map(|c| c.value).sum(),
        }
    }

    fn sign(&self, tx: &mut Transaction, inputs: &[Coin]) {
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
            tx.witnesses[i] = vec![sig, self.public[u.key].serialize().to_vec()];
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
        let mut draft = self.prepare(rpc, dest, amount, fee_rate, &|_| false)?;
        self.finish(path, &mut draft)?;
        broadcast(rpc, &draft.tx).map_err(|e| explain(&draft.tx, &e))
    }

    /// Prépare un envoi sans rien signer, enregistrer ni envoyer, et sans les pièces `reserved` (déjà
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
        let least = dust_threshold(&dest_script);
        if amount < least {
            return Err(format!(
                "montant trop petit : au moins {}",
                format_amount(least)
            ));
        }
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
        // Toutes les entrées pèsent pareil : poids de `n` entrées sans refaire la transaction.
        let weights = coins.first().map_or((0, 0), |c| {
            let one = build(&[c], Some(0)).weight();
            (one, build(&[c, c], Some(0)).weight() - one)
        });
        let weight = |n: usize| {
            let longer_count = if n >= 0xfd { 8 } else { 0 };
            weights.0 + (n - 1) * weights.1 + longer_count
        };
        let fee_for = |n: usize| ((weight(n).div_ceil(4) as i64) * rate + 999) / 1000;
        let available: i64 = coins.iter().map(|c| c.value).sum();
        let mut chosen: Vec<&Coin> = Vec::new();
        let mut total = 0;
        let mut plan = None;
        for c in &coins {
            let n = chosen.len() + 1;
            if weight(n) > MAX_STANDARD_TX_WEIGHT && amount < available {
                return Err(format!(
                    "trop de petites pièces pour un seul envoi : au plus {} en une fois. Faites \
                     plusieurs envois",
                    format_amount(total - fee_for(n - 1))
                ));
            }
            chosen.push(c);
            total += c.value;
            let fee = fee_for(n);
            if total >= amount + fee {
                let change = total - amount - fee;
                plan = Some(if change >= DUST { Some(change) } else { None });
                break;
            }
        }
        let Some(change) = plan else {
            let mut msg = format!(
                "fonds insuffisants : {} disponible(s) pour {} plus les frais",
                format_amount(available),
                format_amount(amount)
            );
            if maturing > 0 {
                msg += &format!(
                    " ; {} en maturation (récompenses de minage trop récentes)",
                    format_amount(maturing)
                );
            }
            return Err(msg);
        };
        Ok(Draft {
            tx: build(&chosen, change),
            inputs: chosen.into_iter().cloned().collect(),
            amount,
            fee: total - amount - change.unwrap_or(0),
            change: change.unwrap_or(0),
            base: self.version(),
            after: if change.is_some() {
                after
            } else {
                self.clone()
            },
        })
    }

    /// Prépare le déplacement des pièces hors de la chaîne 0 vers une adresse de cette chaîne.
    /// Les plus grosses d'abord ; à refaire s'il y en a trop pour une fois.
    pub fn prepare_move(
        &self,
        rpc: &dyn NodeRpc,
        reserved: &dyn Fn(&OutPoint) -> bool,
    ) -> Result<(Draft, String), String> {
        if !self.has_words() {
            return Err("ce portefeuille n'a pas encore de 24 mots".into());
        }
        let rate = Self::fee_rate(rpc, None)?;
        let mut coins = self.coins(rpc)?;
        coins.retain(|c| c.spendable && !self.in_words(c.key) && !reserved(&c.outpoint));
        coins.sort_by_key(|c| std::cmp::Reverse(c.value));
        let mut after = self.clone();
        // Vers la dernière adresse donnée, si les mots la couvrent : pas une de plus à chaque fois.
        let to = match self.given().last().filter(|i| self.in_words(*i)) {
            Some(last) => last,
            None => after.take_key()?,
        };
        if !after.in_words(to) {
            return Err("prochaine adresse hors des 24 mots : rien n'a été préparé".into());
        }
        let mut tx = Transaction {
            version: 2,
            inputs: vec![],
            outputs: vec![TxOut {
                value: 0,
                script_pubkey: after.script(to),
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let mut inputs = Vec::new();
        for c in coins {
            tx.inputs.push(TxIn {
                prevout: c.outpoint.clone(),
                script_sig: vec![],
                sequence: 0xffff_fffd,
            });
            tx.witnesses.push(vec![vec![0u8; 72], vec![0u8; 33]]);
            // Le calcul complet du poids à chaque pièce serait lent : 4 × 41 + 109 par entrée, au plus.
            if 400 + 273 * (inputs.len() + 1) > MAX_STANDARD_TX_WEIGHT {
                tx.inputs.pop();
                tx.witnesses.pop();
                break;
            }
            inputs.push(c);
        }
        let total: i64 = inputs.iter().map(|c| c.value).sum();
        let fee = ((tx.weight().div_ceil(4) as i64) * rate + 999) / 1000;
        if total - fee < DUST {
            return Err(
                "aucune pièce à déplacer pour l'instant (celles du minage sont trop récentes)"
                    .into(),
            );
        }
        tx.outputs[0].value = total - fee;
        let address = after.address(to);
        let draft = Draft {
            tx,
            inputs,
            amount: total - fee,
            fee,
            change: 0,
            base: self.version(),
            after,
        };
        Ok((draft, address))
    }

    fn version(&self) -> (usize, String) {
        (self.used, self.fingerprint(self.public.len()))
    }

    /// Signe l'envoi et enregistre la clé de la monnaie rendue : à faire avant `broadcast`. Refusé
    /// si le portefeuille a changé depuis `prepare` : cette clé a pu servir, ou une autre être
    /// ajoutée.
    pub fn finish(&mut self, path: &Path, draft: &mut Draft) -> Result<(), String> {
        if let Some(mut next) = self.signed(draft)? {
            next.save(path)?;
            *self = next;
        }
        Ok(())
    }

    /// Signe l'envoi. Rend le portefeuille à enregistrer avant `broadcast`, s'il a changé.
    pub fn signed(&self, draft: &mut Draft) -> Result<Option<Wallet>, String> {
        if self.version() != draft.base {
            return Err(CHANGED.into());
        }
        if self.is_locked() {
            return Err("portefeuille verrouillé : mot de passe attendu".into());
        }
        self.sign(&mut draft.tx, &draft.inputs);
        // Une clé d'ici a été prise, pour la monnaie rendue ou un déplacement.
        if draft.after.used == self.used {
            return Ok(None);
        }
        let mut next = self.clone();
        if draft.after.public.len() > next.public.len() {
            next = draft.after.clone(); // clé tirée pour cet envoi, réserve vide
        }
        next.used = draft.after.used;
        if next.has_password() && next.public.len() - next.used < REFILL_BELOW {
            next.refill()?;
        }
        Ok(Some(next))
    }
}

/// Donne la transaction au nœud, qui la transmet aux autres ; renvoie son txid.
pub fn broadcast(rpc: &dyn NodeRpc, tx: &Transaction) -> Result<String, String> {
    let expected = internal_to_hex(&tx.txid());
    let txid = match rpc.call("sendrawtransaction", json!([to_hex(&tx.serialize(true))])) {
        // Reçu une première fois, réponse perdue.
        Err(e) if e.contains("txn-already-in-mempool") => return Ok(expected),
        r => r?,
    };
    match txid.as_str() {
        Some(t) if t == expected => Ok(expected),
        _ => Err(format!("réponse inattendue du nœud : {txid}")),
    }
}

/// Pourquoi un envoi n'a pas été confirmé par le nœud, et quoi faire.
pub fn explain(tx: &Transaction, e: &str) -> String {
    if e.contains("txn-mempool-conflict") {
        return "rien n'a été envoyé : un envoi en attente utilise déjà ces pièces. Attendez le prochain \
                bloc, puis recommencez"
            .into();
    }
    if e.contains(REFUSED) {
        return format!("rien n'a été envoyé : {e}");
    }
    format!(
        "réponse du nœud perdue, l'envoi {} est peut-être parti : vérifiez le solde après le prochain bloc \
         avant de recommencer ({e})",
        internal_to_hex(&tx.txid())
    )
}

/// Demande un mot de passe dans le terminal, sans l'afficher.
fn ask_terminal(question: &str) -> Result<Password, String> {
    // Avec les 24 mots, la phrase est déjà traduite : ils ne passent pas par la table.
    let shown = match question.contains('\n') {
        true => Zeroizing::new(question.to_string()),
        false => Zeroizing::new(tr(question)),
    };
    let answer = rpassword::prompt_password(format!("{} : ", *shown))
        .map(Zeroizing::new)
        .map_err(|e| format!("mot de passe à taper dans un terminal : {e}"));
    // Les 24 mots (seule question sur plusieurs lignes) ne restent ni à l'écran ni dans l'historique.
    if question.contains('\n') {
        if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
            let _ = tty.write_all(b"\x1b[H\x1b[2J\x1b[3J");
        }
    }
    answer
}

/// Six lignes de quatre mots numérotés.
fn numbered(words: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(1024));
    for (i, w) in words.split(' ').enumerate() {
        let end = if i % 4 == 3 { "\n" } else { "" };
        *out += &format!("{:>2}. {w:<10}{end}", i + 1);
    }
    out
}

/// Les 24 mots, un par un (ou tous d'un coup), vérifiés au fur et à mesure.
fn ask_words(ask: &dyn Fn(&str) -> Result<Password, String>) -> Result<Entropy, String> {
    let mut all = Zeroizing::new(String::with_capacity(512));
    for n in 1..=words::COUNT {
        let mut question = format!("Mot n° {n} sur {}", words::COUNT);
        loop {
            let word = ask(&question)?;
            if n == 1 && word.split_whitespace().count() == words::COUNT {
                return words::read(&word);
            }
            if words::known(&word) {
                *all += word.trim();
                *all += " ";
                break;
            }
            question = format!("Pas dans la liste. Mot n° {n}, encore une fois");
        }
    }
    words::read(&all)
}

/// Trois places différentes, au hasard, parmi les 24.
pub fn quiz() -> Result<[usize; 3], String> {
    loop {
        let r: [u8; 3] = random()?;
        let q = r.map(|b| b as usize % words::COUNT);
        if q[0] != q[1] && q[1] != q[2] && q[0] != q[2] {
            return Ok(q);
        }
    }
}

/// Commandes `wallet new | address | balance | password | words | move | restore | search | send ADRESSE MONTANT` ; renvoie le texte
/// à afficher (jamais une clé privée).
pub fn run_command(
    args: &[&str],
    path: &Path,
    network: &str,
    rpc: Option<&dyn NodeRpc>,
) -> Result<String, String> {
    run_command_asking(args, path, network, rpc, &ask_terminal)
}

/// Comme `run_command`, mots de passe donnés par `ask`.
fn run_command_asking(
    args: &[&str],
    path: &Path,
    network: &str,
    rpc: Option<&dyn NodeRpc>,
    ask: &dyn Fn(&str) -> Result<Password, String>,
) -> Result<String, String> {
    let unlock = |w: &mut Wallet| match w.is_locked() {
        true => w.unlock(&ask("Mot de passe du portefeuille")?),
        false => Ok(()),
    };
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
            if w.keypool_empty() {
                unlock(&mut w)?;
            }
            let total = w.key_counts().1;
            let mut out = format!("{}\n", w.new_address(path)?);
            if w.key_counts().1 > total {
                out += NEW_KEYS;
            }
            Ok(out)
        }
        ["balance"] => {
            let b = Wallet::load(path, network)?.balance(need_rpc()?)?;
            let mut out = format!(
                "disponible    : {}\nen maturation : {}\n",
                format_amount(b.available),
                format_amount(b.maturing)
            );
            if b.recent > 0 {
                out += &format!(
                    "dont récent   : {} (pas encore définitif, peut encore être annulé)\n",
                    format_amount(b.recent)
                );
            }
            Ok(out)
        }
        ["password"] => {
            let mut w = Wallet::load(path, network)?;
            let first = !w.has_password();
            if first {
                eprintln!(
                    "Le mot de passe sera demandé à chaque envoi. Oublié, personne ne peut le \
                     retrouver : les pièces seraient perdues."
                );
            } else {
                w.unlock(&ask("Mot de passe actuel")?)?;
            }
            let new = ask("Nouveau mot de passe")?;
            check_new_password(&new)?;
            if ask("Le même, encore une fois")? != new {
                return Err("les deux mots de passe sont différents : rien n'a changé".into());
            }
            w.set_password(path, &new)?;
            let old = if first {
                "les anciennes ne sont pas protégées"
            } else {
                "les anciennes gardent l'ancien mot de passe"
            };
            Ok(format!(
                "mot de passe enregistré\nRefaites une sauvegarde de {} : {old}.\n",
                path.display()
            ))
        }
        ["words"] => {
            let mut w = Wallet::load(path, network)?;
            if !w.has_password() {
                return Err("mettez d'abord un mot de passe : monnaie wallet password".into());
            }
            unlock(&mut w)?;
            if let Some(words) = w.words() {
                let end = tr("Entrée pour finir");
                ask(&format!("{}\n{end}", *numbered(&words)))?;
                return Ok(String::new());
            }
            let entropy = Wallet::new_words()?;
            let words = words::phrase(&entropy);
            let first = tr(
                "Écrivez ces 24 mots sur papier, dans l'ordre. Qui les a peut prendre vos pièces : ni \
                 photo, ni fichier, ni message.",
            );
            let end = tr("Entrée quand c'est écrit");
            ask(&format!("{first}\n\n{}\n{end}", *numbered(&words)))?;
            for n in quiz()? {
                let answer = ask(&format!("Vérification, mot n° {}", n + 1))?;
                if Some(answer.trim().to_lowercase().as_str()) != words.split(' ').nth(n) {
                    return Err("ce n'est pas le bon mot : rien n'a changé. Ces 24 mots ne servent à rien, \
                                jetez-les et recommencez"
                        .into());
                }
            }
            w.add_words(path, entropy)?;
            let address = w.new_address(path)?;
            Ok(format!(
                "24 mots enregistrés\n{}Votre nouvelle adresse :\n{address}\n",
                if w.words_cover_all() {
                    ""
                } else {
                    "Ils ne couvrent PAS les adresses déjà données. Déplacez vos pièces avec « wallet \
                     move », donnez la nouvelle adresse à vos mineurs, et gardez pour toujours une \
                     sauvegarde du fichier : un paiement peut encore arriver sur une ancienne adresse.\n"
                }
            ))
        }
        ["move"] => {
            let rpc = need_rpc()?;
            let mut w = Wallet::load(path, network)?;
            unlock(&mut w)?;
            let (mut draft, address) = w.prepare_move(rpc, &|_| false)?;
            w.finish(path, &mut draft)?;
            let txid = broadcast(rpc, &draft.tx).map_err(|e| explain(&draft.tx, &e))?;
            Ok(format!(
                "{} déplacé(s) vers {address}, frais {}, txid {txid}\nRecommencez après le prochain bloc \
                 s'il en reste.\n",
                format_amount(draft.amount),
                format_amount(draft.fee)
            ))
        }
        ["search"] => {
            let rpc = need_rpc()?;
            let mut w = Wallet::load(path, network)?;
            unlock(&mut w)?;
            Ok(match w.search_more(path, rpc)? {
                0 => "aucune autre pièce trouvée\n".into(),
                n => format!("{n} pièce(s) trouvée(s)\n"),
            })
        }
        ["restore"] => {
            let rpc = need_rpc()?;
            if path.exists() {
                return Err(format!(
                    "{} existe déjà : portefeuille conservé",
                    path.display()
                ));
            }
            let entropy = ask_words(ask)?;
            let new = ask("Nouveau mot de passe")?;
            check_new_password(&new)?;
            if ask("Le même, encore une fois")? != new {
                return Err("les deux mots de passe sont différents : rien n'a été créé".into());
            }
            let w = Wallet::restore(path, network, entropy, &new, rpc)?;
            let coins = w.coins(rpc)?;
            let b = Wallet::balance_of(&coins);
            Ok(format!(
                "portefeuille refait : {}\n{}disponible    : {}\nen maturation : {}\n",
                path.display(),
                if w.given().is_empty() && coins.is_empty() {
                    "AUCUNE PIÈCE TROUVÉE : vérifiez vos mots, ou cherchez plus loin avec « wallet search »\n"
                } else {
                    ""
                },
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
            unlock(&mut w)?;
            let total = w.key_counts().1;
            let sent = w.send(path, need_rpc()?, dest, amount, fee_rate);
            // Même si l'envoi échoue ensuite : les clés, elles, sont enregistrées.
            let warning = if w.key_counts().1 > total {
                NEW_KEYS
            } else {
                ""
            };
            match sent {
                Ok(txid) => Ok(format!("envoyé, txid {txid}\n{warning}")),
                Err(e) if warning.is_empty() => Err(e),
                Err(e) => Err(format!("{e}\n{warning}")),
            }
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
                "listunspent" => {
                    let asked = params[0].as_array().unwrap();
                    let coins = self.unspent.as_array().unwrap().iter();
                    Ok(coins
                        .filter(|c| asked.contains(&c["script"]))
                        .cloned()
                        .collect())
                }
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
    fn coins_that_can_still_be_undone_are_counted_apart() {
        let w = Wallet::from_secrets("regtest", vec![[4u8; 32], [5u8; 32], [6u8; 32]]).unwrap();
        let mut coins = [0, 1, 2].map(|k| coin(&w, k, (k as i64 + 1) * COIN, false, 5));
        coins[0]["final"] = json!(true);
        coins[1]["final"] = json!(false);
        // Le troisième vient d'un nœud qui ne le dit pas.
        let mock = MockNode {
            unspent: json!(coins),
            sent: Default::default(),
        };
        let b = w.balance(&mock).unwrap();
        assert_eq!((b.available, b.recent), (6 * COIN, 2 * COIN));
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
        let mut d = w.prepare(&node, &dest, COIN, None, &|_| false).unwrap();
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
        assert!(w.finish(&path, &mut d).is_err());
        let mut d = w.prepare(&node, &dest, COIN, None, &|_| false).unwrap();
        w.finish(&path, &mut d).unwrap();
        assert_eq!(Wallet::load(&path, "main").unwrap().key_counts(), (3, 100));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Vider une adresse de minage : plus de mille récompenses dans un envoi que le nœud accepte ;
    /// au-delà de la limite, le montant proposé passe.
    #[test]
    fn too_many_rewards_for_one_send_gives_the_largest_amount() {
        let dir = temp_dir("sweep");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        w.set_password(&path, PASS).unwrap();
        let script = w.script(w.given().start);
        let count = 1_600;
        let mut coins = std::collections::HashMap::new();
        let list: Vec<Value> = (0..count)
            .map(|i| {
                let txid = crate::header::sha256d(&[(i % 256) as u8, (i / 256) as u8]);
                let coin = crate::utxo::Coin {
                    value: 50 * COIN,
                    script: script.clone(),
                    height: 1,
                    coinbase: true,
                };
                coins.insert(OutPoint { txid, vout: 0 }, coin);
                json!({"txid": internal_to_hex(&txid), "vout": 0, "value": 50 * COIN, "height": 1,
                    "coinbase": true, "confirmations": 2_000, "spendable": true,
                    "script": to_hex(&script)})
            })
            .collect();
        let mock = MockNode {
            unspent: Value::Array(list),
            sent: RefCell::new(vec![]),
        };
        let dest = w.new_address(&path).unwrap();
        let ask = |amount| w.prepare(&mock, &dest, amount, None, &|_| false);
        let all = 50 * COIN * count as i64;
        let err = ask(all).err().unwrap();
        assert!(err.contains("fonds insuffisants"), "{err}");
        let err = ask(all - COIN / 100).err().unwrap();
        let most = err.split("au plus ").nth(1).expect(&err);
        let most = parse_amount(most.split(' ').next().unwrap()).unwrap();
        assert!(ask(most + 1).is_err());
        // Poids calculé et poids réel : mêmes frais, avant et après 253 entrées.
        for n in [1, 2, 252, 253, 1_000] {
            let d = ask(50 * COIN * n - COIN).unwrap();
            assert_eq!((d.tx.inputs.len() as i64, d.fee), (n, d.tx.vsize() as i64));
        }
        let mut d = ask(most).unwrap();
        assert!(d.tx.inputs.len() > 1_400 && d.tx.weight() <= MAX_STANDARD_TX_WEIGHT);
        w.finish(&path, &mut d).unwrap();
        let mut pool = crate::mempool::Mempool::new();
        pool.accept_tx(d.tx.clone(), &mut coins, 2_000, 0).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    const PASS: &str = "quatre mots bien longs";

    fn verifies(tx: &Transaction, i: usize, script: &[u8], value: i64) -> bool {
        crate::script::verify_input(tx, i, script, value, crate::script::CONSENSUS_FLAGS).is_ok()
    }

    /// Portefeuille avec mot de passe et 3 adresses données avant lui ; rend ses secrets.
    fn protected(name: &str) -> (std::path::PathBuf, std::path::PathBuf, Vec<String>) {
        let dir = temp_dir(name);
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        for _ in 0..3 {
            w.new_address(&path).unwrap();
        }
        w.set_password(&path, PASS).unwrap();
        let secrets = w.secrets_hex();
        (dir, path, secrets)
    }

    #[test]
    fn password_hides_every_key_and_loses_none() {
        let dir = temp_dir("pass");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        let given: Vec<String> = (0..3).map(|_| w.new_address(&path).unwrap()).collect();
        let before = w.secrets_hex();
        assert!(w.set_password(&path, "court").is_err());
        assert!(!Wallet::load(&path, "regtest").unwrap().has_password());
        w.set_password(&path, PASS).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        for s in before.iter().chain(&w.secrets_hex()) {
            assert!(!text.contains(s.as_str()), "clé privée en clair");
        }
        assert!(!text.contains(PASS) && !dir.join("wallet.json.tmp").exists());
        let mut again = Wallet::load(&path, "regtest").unwrap();
        assert!(again.is_locked() && again.secrets_hex().is_empty());
        let shown: Vec<String> = again.given().map(|i| again.address(i)).collect();
        assert_eq!(shown, given, "mêmes adresses montrées");
        assert_eq!(
            again.unlock("mauvais mot de passe").unwrap_err(),
            crate::walletlock::WRONG_PASSWORD
        );
        assert!(again.is_locked());
        again.unlock(PASS).unwrap();
        let after = again.secrets_hex();
        assert!(before.iter().all(|s| after.contains(s)));
        // Adresses suivantes : absentes des anciennes sauvegardes, présentes dans une nouvelle.
        let mut locked = Wallet::load(&path, "regtest").unwrap();
        for _ in 0..KEYPOOL_SIZE {
            let a = locked.new_address(&path).unwrap();
            let i = (0..after.len()).find(|i| again.address(*i) == a).unwrap();
            assert!(!before.contains(&after[i]));
        }
        assert!(
            locked.new_address(&path).is_err(),
            "réserve vide : mot de passe attendu"
        );
        locked.unlock(PASS).unwrap();
        locked.new_address(&path).unwrap();
        let mut end = Wallet::load(&path, "regtest").unwrap();
        end.unlock(PASS).unwrap();
        assert_eq!(end.key_counts(), (201, 300));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sending_needs_the_password_but_the_draft_does_not() {
        let (dir, path, _) = protected("passsend");
        let mut w = Wallet::load(&path, "regtest").unwrap();
        let key = w.given().start;
        let mock = MockNode {
            unspent: json!([coin(&w, key, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        assert_eq!(w.balance(&mock).unwrap().available, 5 * COIN);
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let mut d = w.prepare(&mock, &dest, COIN, None, &|_| false).unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert!(w.finish(&path, &mut d).unwrap_err().contains("verrouillé"));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        w.unlock(PASS).unwrap();
        w.finish(&path, &mut d).unwrap();
        assert!(verifies(&d.tx, 0, &w.script(key), 5 * COIN));
        let mut again = Wallet::load(&path, "regtest").unwrap();
        assert_eq!(d.tx.outputs[1].script_pubkey, again.script(again.used - 1));
        again.unlock(PASS).unwrap();
        // Réserve presque vide : complétée par l'envoi.
        again.used = again.public.len() - 5;
        again.save(&path).unwrap();
        again.send(&path, &mock, &dest, COIN, None).unwrap();
        assert_eq!(again.public.len() - again.used, 104);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn password_can_be_changed_and_is_asked_only_when_needed() {
        let (dir, path, secrets) = protected("passcli");
        let w = Wallet::load(&path, "regtest").unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, w.given().start, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let run = |args: &[&str], answers: &[&str]| {
            let left = RefCell::new(answers.iter().rev().collect::<Vec<_>>());
            let ask = |_: &str| {
                let a = left.borrow_mut().pop().ok_or("question en trop")?;
                Ok(Zeroizing::new(a.to_string()))
            };
            let r = run_command_asking(args, &path, "regtest", Some(&mock), &ask);
            assert!(r.is_err() || left.borrow().is_empty(), "question manquante");
            r
        };
        run(&["balance"], &[]).unwrap();
        run(&["address"], &[]).unwrap();
        run(&["send", &dest, "1"], &["mauvais mot de passe"]).unwrap_err();
        assert!(mock.sent.borrow().is_empty());
        run(&["send", &dest, "1"], &[PASS]).unwrap();
        assert_eq!(mock.sent.borrow().len(), 1);

        let new = "un autre, plus sûr";
        run(&["password"], &["mauvais mot de passe", new, new]).unwrap_err();
        run(&["password"], &[PASS, new, "faute de frappe"]).unwrap_err();
        run(&["send", &dest, "1"], &[PASS]).unwrap();
        run(&["password"], &[PASS, new, new]).unwrap();
        run(&["send", &dest, "1"], &[PASS]).unwrap_err();
        run(&["send", &dest, "1"], &[new]).unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock(new).unwrap();
        assert_eq!(w.secrets_hex(), secrets);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn altered_file_is_refused() {
        let (dir, path, _) = protected("passalter");
        let good: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let other = Wallet::from_secrets("regtest", vec![[5; 32]]).unwrap();
        let other = to_hex(&other.public[0].serialize());
        type Change<'a> = &'a dyn Fn(&mut Value);
        let changes: [(bool, Change); 6] = [
            // Adresse remplacée par celle d'un autre : vue dès que le mot de passe est donné.
            (true, &|v| v["public"][50] = json!(other)),
            (true, &|v| v["lock"]["passes"] = json!(1)),
            (true, &|v| {
                let d = v["lock"]["data"].as_str().unwrap().to_string();
                let flipped = if d.starts_with('0') { "1" } else { "0" };
                v["lock"]["data"] = json!(format!("{flipped}{}", &d[1..]));
            }),
            (false, &|v| {
                v["lock"]["memory_kib"] = json!(4_000_000_000u64)
            }),
            (false, &|v| v["used"] = json!(9_999)),
            (false, &|v| v["lock"]["kdf"] = json!("autre")),
        ];
        for (i, (loads, change)) in changes.iter().enumerate() {
            let mut v = good.clone();
            change(&mut v);
            std::fs::write(&path, v.to_string()).unwrap();
            let w = Wallet::load(&path, "regtest");
            assert_eq!(w.is_ok(), *loads, "cas {i}");
            if let Ok(mut w) = w {
                assert!(w.unlock(PASS).is_err(), "cas {i}");
                assert!(w.is_locked(), "cas {i}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Compteurs baissés dans le fichier : la monnaie rendue irait à une clé que d'anciennes
    /// sauvegardes ont en clair.
    #[test]
    fn counters_cannot_be_lowered_to_reuse_old_keys() {
        let (dir, path, _) = protected("passcount");
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap(); // verrouillé : seul `used` avance
        let good: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            (good["used"].as_u64(), good["sealed_used"].as_u64()),
            (Some(101), Some(100))
        );
        assert!(w.unlock(PASS).is_ok());
        for (retired, sealed, used, loads) in [
            (97, 100, 50, false),
            (0, 0, 5, true),
            (97, 98, 98, true),
            (5, 100, 101, true),
            (100, 97, 101, false),
        ] {
            let mut v = good.clone();
            (v["retired"], v["sealed_used"], v["used"]) =
                (json!(retired), json!(sealed), json!(used));
            for version in [3, 2] {
                v["version"] = json!(version); // ni en se faisant passer pour un ancien fichier
                std::fs::write(&path, v.to_string()).unwrap();
                let w = Wallet::load(&path, "regtest");
                assert!(
                    version == 2 || w.is_ok() == loads,
                    "{retired} {sealed} {used}"
                );
                assert!(w.map_or(true, |mut w| w.unlock(PASS).is_err()));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_2_file_still_opens_and_is_upgraded() {
        let (dir, path, secrets) = protected("passv2");
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock(PASS).unwrap();
        w.unbound = true;
        let raw: Vec<u8> = w.keys.iter().flat_map(|k| k.secret_bytes()).collect();
        let bound = w.public_bytes();
        w.lock.as_mut().unwrap().seal(&raw, &bound).unwrap();
        let public: Vec<String> = w.public.iter().map(|k| to_hex(&k.serialize())).collect();
        let v2 = json!({"version": 2, "network": "regtest", "public": public, "used": w.used,
            "retired": w.retired, "lock": w.lock.as_ref().unwrap().to_json()});
        std::fs::write(&path, v2.to_string()).unwrap();
        let version = || -> Value {
            let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            v["version"].clone()
        };
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        assert_eq!(version(), 2, "verrouillé : rien n'est rechiffré");
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock(PASS).unwrap();
        assert_eq!(w.secrets_hex(), secrets);
        w.save(&path).unwrap();
        assert_eq!(version(), 3);
        Wallet::load(&path, "regtest")
            .unwrap()
            .unlock(PASS)
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// La fenêtre écrit pendant que la ligne de commande attend un mot de passe au clavier : rien
    /// de ce qu'elle a enregistré n'est écrasé.
    #[test]
    fn two_programs_never_overwrite_each_other() {
        let dir = temp_dir("deux");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let other = |change: &dyn Fn(&mut Wallet)| {
            let mut w = Wallet::load(&path, "regtest").unwrap();
            change(&mut w);
            std::fs::read(&path).unwrap()
        };
        let after = RefCell::new(vec![]);
        let ask = |answer: &str, change: &dyn Fn(&mut Wallet)| {
            if after.borrow().is_empty() {
                *after.borrow_mut() = other(change);
            }
            Ok(Password::new(answer.into()))
        };
        // Premier mot de passe des deux côtés.
        let set = |w: &mut Wallet| w.set_password(&path, PASS).unwrap();
        let command = |args: &[&str], rpc, ask: &dyn Fn(&str) -> Result<Password, String>| {
            run_command_asking(args, &path, "regtest", rpc, ask).unwrap_err()
        };
        let err = command(&["password"], None, &|_| ask("un autre mot de passe", &set));
        assert_eq!(err, CHANGED);
        assert_eq!(std::fs::read(&path).unwrap(), *after.borrow());

        // Mot de passe changé pendant un envoi : l'ancien ne revient pas, rien n'est envoyé.
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, w.given().start, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        after.borrow_mut().clear();
        let change = |w: &mut Wallet| {
            w.unlock(PASS).unwrap();
            w.set_password(&path, "encore un autre").unwrap();
        };
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let err = command(&["send", &dest, "1"], Some(&mock), &|_| ask(PASS, &change));
        assert_eq!(err, CHANGED);
        assert_eq!(std::fs::read(&path).unwrap(), *after.borrow());
        assert!(mock.sent.borrow().is_empty());

        // Portefeuille retiré entre-temps : pas recréé en douce.
        let mut w = Wallet::load(&path, "regtest").unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(w.new_address(&path).is_err() && !path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn addresses_given_at_the_same_time_all_keep_their_key() {
        let dir = temp_dir("meme-temps");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let give = || -> Vec<String> {
            let one = |_| run_command(&["address"], &path, "regtest", None).ok();
            (0..80).filter_map(one).collect()
        };
        let given = std::thread::scope(|s| {
            let threads = [s.spawn(give), s.spawn(give), s.spawn(give)];
            threads.map(|t| t.join().unwrap()).concat()
        });
        let w = Wallet::load(&path, "regtest").unwrap();
        let mut kept: Vec<String> = w.given().map(|i| w.address(i)).collect();
        let mut given: Vec<&str> = given.iter().map(|a| a.lines().next().unwrap()).collect();
        assert!(given.len() > KEYPOOL_SIZE.min(80));
        (given.sort(), kept.sort());
        assert_eq!(given, kept, "chaque adresse une seule fois, avec sa clé");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dès que des clés hors des sauvegardes sont ajoutées, la ligne de commande le dit.
    #[test]
    fn command_line_tells_when_a_backup_is_outdated() {
        let (dir, path, _) = protected("perimee");
        let ask = |_: &str| Ok(Password::new(PASS.into()));
        let w = Wallet::load(&path, "regtest").unwrap();
        let mock = MockNode {
            unspent: json!([coin(&w, 0, 5 * COIN, false, 3)]),
            sent: RefCell::new(vec![]),
        };
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let mut total = w.key_counts().1;
        let mut warned = [0, 0];
        for i in 0..230 {
            let send = i < 130;
            let args: &[&str] = if send {
                &["send", &dest, "1"]
            } else {
                &["address"]
            };
            let out = run_command_asking(args, &path, "regtest", Some(&mock), &ask).unwrap();
            let now = Wallet::load(&path, "regtest").unwrap().key_counts().1;
            assert_eq!(out.contains(NEW_KEYS), now > total, "{i}");
            warned[send as usize] += (now > total) as usize;
            total = now;
        }
        assert!(warned[0] > 0 && warned[1] > 0, "{warned:?}");

        // Le nœud refuse l'envoi qui a complété la réserve : l'avertissement reste.
        let mut w = Wallet::load(&path, "regtest").unwrap();
        while w.public.len() - w.used >= REFILL_BELOW {
            w.new_address(&path).unwrap();
        }
        let node = Refusing(mock, "transaction refusée : essai");
        let send = ["send", &dest, "1"];
        let err = run_command_asking(&send, &path, "regtest", Some(&node), &ask).unwrap_err();
        assert!(
            err.contains("rien n'a été envoyé") && err.contains(NEW_KEYS),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nœud qui répond une erreur à `sendrawtransaction`.
    struct Refusing(MockNode, &'static str);

    impl NodeRpc for Refusing {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "sendrawtransaction" => Err(self.1.into()),
                _ => self.0.call(method, params),
            }
        }
    }

    #[test]
    fn lost_answer_dust_and_absurd_answers_are_explained() {
        let dir = temp_dir("reponses");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        let good = coin(&w, 0, 5 * COIN, false, 3);
        let node = |c: &Value, error| {
            let mock = MockNode {
                unspent: json!([c]),
                sent: RefCell::new(vec![]),
            };
            Refusing(mock, error)
        };
        let dest = crate::address::p2wpkh_address(&[9u8; 20]);
        let mut send = |n: &Refusing, v| w.send(&path, n, &dest, v, None);
        let already = "transaction refusée : txn-already-in-mempool";
        assert!(send(&node(&good, already), COIN).is_ok());
        let err = send(&node(&good, "délai dépassé"), COIN).unwrap_err();
        assert!(err.contains("peut-être parti"), "{err}");
        let err = send(&node(&good, ""), DUST - 1).unwrap_err();
        assert!(err.contains("trop petit"), "{err}");
        for (field, bad) in [
            ("txid", json!("\u{e9}".repeat(32))),
            ("txid", json!("zz".repeat(32))),
            ("value", json!(-1)),
            ("value", json!(i64::MAX)),
        ] {
            let mut c = good.clone();
            c[field] = bad;
            let err = send(&node(&c, ""), COIN).unwrap_err();
            assert!(err.contains("réponse du nœud"), "{err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_keeps_the_old_wallet() {
        let dir = temp_dir("passdisk");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        std::fs::create_dir(dir.join("wallet.json.tmp")).unwrap(); // l'écriture échoue
        assert!(w.set_password(&path, PASS).is_err());
        assert!(!w.has_password());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn entropy(b: u8) -> Entropy {
        Zeroizing::new([b; 32])
    }

    /// Portefeuille ordinaire avec un mot de passe et deux adresses données, puis 24 mots.
    fn with_words(path: &Path) -> (Wallet, Vec<String>) {
        create_wallet(path, "regtest").unwrap();
        let mut w = Wallet::load(path, "regtest").unwrap();
        let mut given = vec![w.new_address(path).unwrap()];
        w.set_password(path, "un mot de passe").unwrap();
        given.push(w.new_address(path).unwrap());
        w.add_words(path, entropy(7)).unwrap();
        (w, given)
    }

    #[test]
    fn words_cover_new_keys_and_lose_no_old_one() {
        let dir = temp_dir("words");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        assert!(w
            .add_words(&path, entropy(7))
            .unwrap_err()
            .contains("mot de passe"));
        let first = w.new_address(&path).unwrap();
        w.set_password(&path, "un mot de passe").unwrap();
        let second = w.new_address(&path).unwrap();
        let old: std::collections::HashSet<_> = w.secrets_hex().into_iter().collect();
        let mut locked = Wallet::load(&path, "regtest").unwrap();
        assert!(locked
            .add_words(&path, entropy(7))
            .unwrap_err()
            .contains("verrouillé"));
        w.add_words(&path, entropy(7)).unwrap();
        assert!(w.add_words(&path, entropy(8)).is_err());

        // Relu : toutes les anciennes clés, les adresses données toujours montrées.
        let mut w = Wallet::load(&path, "regtest").unwrap();
        assert!(w.has_words() && w.words().is_none() && w.is_locked());
        // La prochaine adresse vient des mots, même verrouillé.
        let new = w.new_address(&path).unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock("un mot de passe").unwrap();
        assert_eq!(*w.words().unwrap(), *words::phrase(&entropy(7)));
        let keys: std::collections::HashSet<_> = w.secrets_hex().into_iter().collect();
        assert!(old.is_subset(&keys));
        let shown: Vec<String> = w.given().map(|i| w.address(i)).collect();
        for a in [&first, &second, &new] {
            assert!(shown.contains(a));
        }
        let expected = words::keys(&entropy(7), "regtest", 0, 0..1).unwrap()[0];
        let last = w.given().end - 1;
        assert_eq!((w.keys[last], w.address(last)), (expected, new));
        assert!(w.in_words(last) && !w.in_words(last - 1));

        // Changer le mot de passe garde les mots ; aucun secret en clair dans le fichier.
        w.set_password(&path, "un autre mot de passe").unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&to_hex(&[7; 32])) && !raw.contains(&w.secrets_hex()[last]));
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock("un autre mot de passe").unwrap();
        assert_eq!(*w.words().unwrap(), *words::phrase(&entropy(7)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_words_limit_is_seen() {
        let dir = temp_dir("words-limit");
        let path = dir.join("wallet.json");
        with_words(&path);
        let good: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (name, value) in [
            ("words_from", json!(0)),
            (
                "words_from",
                json!(good["words_from"].as_u64().unwrap() + 1),
            ),
            ("version", json!(3)),
        ] {
            let mut v = good.clone();
            v[name] = value;
            std::fs::write(&path, v.to_string()).unwrap();
            let mut w = Wallet::load(&path, "regtest").unwrap();
            assert!(w.unlock("un mot de passe").is_err(), "{name}");
        }
        let mut v = good.clone();
        v["words_from"] = json!(100_000);
        std::fs::write(&path, v.to_string()).unwrap();
        assert!(Wallet::load(&path, "regtest").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mainnet_word_addresses() {
        let entropy = words::read(&format!("{}art", "abandon ".repeat(23))).unwrap();
        let mut w = Wallet::from_secrets("main", vec![]).unwrap();
        let hrp = params::params_for(params::Network::Main).bech32_hrp;
        for (chain, address) in [
            (0, "bxl1q66y4mafz5cpfvre09lrx2erjfxdqa7c68ds696"),
            (1, "bxl1qeel407kvvcz94cx20s7fr0tvd8q9myswa8fpyv"),
        ] {
            w.add_keys(words::keys(&entropy, "main", chain, 0..1).unwrap());
            assert_eq!(
                w.script(chain as usize),
                crate::address::bech32_v0_script(address, hrp).unwrap()
            );
        }
    }

    fn word_chain(chain: u32, count: usize) -> Wallet {
        let mut w = Wallet::from_secrets("regtest", vec![]).unwrap();
        w.add_keys(words::keys(&entropy(7), "regtest", chain, 0..count).unwrap());
        w
    }

    #[test]
    fn restore_with_change_only_can_move_it_to_chain_zero() {
        let dir = temp_dir("restore-change");
        let path = dir.join("wallet.json");
        let change = word_chain(1, 1);
        let normal = word_chain(0, 2);
        let node = node_with(json!([coin(&change, 0, 5 * COIN, false, 9)]));
        let mut w = Wallet::restore(&path, "regtest", entropy(7), PASS, &node).unwrap();
        assert_eq!(w.balance(&node).unwrap().available, 5 * COIN);
        assert!(w.given().is_empty() && w.words_cover_all());
        assert_eq!(w.retired, 1 + CHANGE_KEPT);
        assert_eq!(
            (w.used, w.sealed_used, w.words_from),
            (w.retired, w.retired, Some(w.retired))
        );

        let (mut draft, to) = w.prepare_move(&node, &|_| false).unwrap();
        assert_eq!(to, normal.address(0));
        w.finish(&path, &mut draft).unwrap();
        assert_eq!(draft.tx.inputs.len(), 1);
        assert_eq!(draft.tx.outputs.len(), 1);
        assert_eq!(draft.tx.outputs[0].script_pubkey, normal.script(0));
        assert_eq!(draft.tx.outputs[0].value, 5 * COIN - draft.fee);
        assert!(verifies(&draft.tx, 0, &change.script(0), 5 * COIN));
        let rest = node_with(json!([coin(&normal, 0, 5 * COIN - draft.fee, false, 9)]));
        assert!(w.prepare_move(&rest, &|_| false).is_err());
        assert_eq!(w.new_address(&path).unwrap(), normal.address(1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restore_with_both_chains_signs_both() {
        let dir = temp_dir("restore-both");
        let path = dir.join("wallet.json");
        let change = word_chain(1, 106);
        let normal = word_chain(0, 6);
        let node = node_with(json!([
            coin(&normal, 2, 2 * COIN, false, 9),
            coin(&change, 105, 5 * COIN, false, 9),
        ]));
        let mut w = Wallet::rebuild("regtest", entropy(7), PASS, &node, 200, 100).unwrap();
        w.save(&path).unwrap();
        let file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(file["version"], 4);

        let mut restored = Wallet::load(&path, "regtest").unwrap();
        assert_eq!(restored.balance(&node).unwrap().available, 7 * COIN);
        restored.unlock(PASS).unwrap();
        assert_eq!(restored.keys, w.keys);
        assert_eq!(restored.words(), w.words());
        assert_eq!(
            restored
                .given()
                .map(|i| restored.address(i))
                .collect::<Vec<_>>(),
            (0..3).map(|i| normal.address(i)).collect::<Vec<_>>()
        );
        assert_eq!(restored.new_address(&path).unwrap(), normal.address(3));

        restored
            .send(&path, &node, &normal.address(0), 6 * COIN, None)
            .unwrap();
        let tx = Transaction::from_bytes(&crate::mining::from_hex(&node.sent.borrow()[0]).unwrap())
            .unwrap();
        assert_eq!(tx.inputs.len(), 2);
        assert!(verifies(&tx, 0, &change.script(105), 5 * COIN));
        assert!(verifies(&tx, 1, &normal.script(2), 2 * COIN));
        assert_eq!(tx.outputs[1].script_pubkey, normal.script(4));
        assert_eq!(restored.new_address(&path).unwrap(), normal.address(5));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_more_adds_only_new_change_keys() {
        let change = word_chain(1, 108);
        let normal = word_chain(0, 3);
        for older in [false, true] {
            let dir = temp_dir(if older { "search-old" } else { "search-change" });
            let path = dir.join("wallet.json");
            let mut w = if older {
                with_words(&path).0
            } else {
                Wallet::rebuild("regtest", entropy(7), PASS, &node_with(json!([])), 100, 100)
                    .unwrap()
            };
            assert_eq!(w.retired == 0, !older);
            w.new_address(&path).unwrap();
            let given = w.given().map(|i| w.address(i)).collect::<Vec<_>>();
            let (retired, from) = (w.retired, w.words_from.unwrap());
            let first = coin(&change, 2, COIN, false, 9);
            assert_eq!(
                w.search_more(&path, &node_with(json!([first.clone()]))),
                Ok(1)
            );
            assert_eq!(w.keys[..103], change.keys[..103]);
            assert_eq!((w.retired, w.words_from), (retired + 103, Some(from + 103)));

            let node = node_with(json!([
                first,
                coin(&change, 80, COIN, false, 9),
                coin(&change, 107, COIN, false, 9)
            ]));
            assert_eq!(w.search_more(&path, &node), Ok(1));
            assert_eq!(
                (w.retired, w.words_from),
                (retired + 108 + CHANGE_KEPT, Some(from + 108 + CHANGE_KEPT))
            );
            assert_eq!(w.given().map(|i| w.address(i)).collect::<Vec<_>>(), given);
            assert_eq!(w.balance(&node).unwrap().available, 3 * COIN);
            let before = std::fs::read(&path).unwrap();
            assert_eq!(w.search_more(&path, &node), Ok(0));
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert_eq!(w.new_address(&path).unwrap(), normal.address(1));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn restored_wallet_finds_far_coins_and_spends_them() {
        let dir = temp_dir("restore");
        let path = dir.join("sous-dossier").join("wallet.json");
        let all = words::keys(&entropy(7), "regtest", 0, 0..2000).unwrap();
        let mut original = Wallet::from_secrets("regtest", vec![]).unwrap();
        original.add_keys(all);
        // Adresses vidées entre les deux : 900 clés sans pièce.
        let node = MockNode {
            unspent: json!([
                coin(&original, 3, 2 * COIN, false, 9),
                coin(&original, 903, 5 * COIN, false, 9)
            ]),
            sent: RefCell::new(vec![]),
        };
        let mut w =
            Wallet::restore(&path, "regtest", entropy(7), "un mot de passe", &node).unwrap();
        assert_eq!(w.balance(&node).unwrap().available, 7 * COIN);
        assert_eq!(w.key_counts(), (904, 904 + RESTORE_KEPT));
        // Jamais par-dessus un fichier.
        let before = std::fs::read(&path).unwrap();
        assert!(Wallet::restore(&path, "regtest", entropy(8), "un mot de passe", &node).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // Vide la réserve : la suite vient encore des mots, et un envoi est bien signé.
        for _ in 0..RESTORE_KEPT + 1 {
            w.new_address(&path).unwrap();
        }
        assert_eq!(w.keys[1104], original.keys[1104]);
        let dest = p2wpkh_address(&[9; 20]);
        w.send(&path, &node, &dest, 6 * COIN, None).unwrap();
        let tx = crate::mining::from_hex(&node.sent.borrow()[0]).unwrap();
        let tx = Transaction::from_bytes(&tx).unwrap();
        for (i, (key, value)) in [(903, 5 * COIN), (3, 2 * COIN)].into_iter().enumerate() {
            let flags = crate::script::CONSENSUS_FLAGS;
            assert_eq!(
                crate::script::verify_input(&tx, i, &original.script(key), value, flags),
                Ok(())
            );
        }
        let mut again = Wallet::load(&path, "regtest").unwrap();
        again.unlock("un mot de passe").unwrap();
        assert_eq!(again.keys, w.keys);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn words_by_command_line_then_restored_elsewhere() {
        let dir = temp_dir("words-cli");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.set_password(&path, "un mot de passe").unwrap();
        let before = std::fs::read(&path).unwrap();
        let shown = RefCell::new(Vec::<String>::new());
        // Une personne qui recopie ce qu'elle voit, et se trompe si `wrong`.
        let person = |wrong: bool| {
            let shown = &shown;
            move |q: &str| -> Result<Password, String> {
                if q.contains(" 1. ") {
                    *shown.borrow_mut() = q
                        .split_whitespace()
                        .skip_while(|w| *w != "1.")
                        .filter(|w| !w.ends_with('.'))
                        .take(24)
                        .map(String::from)
                        .collect();
                }
                Ok(Zeroizing::new(match q.rsplit_once("mot n° ") {
                    Some(_) if wrong => "faux".into(),
                    Some((_, n)) => {
                        format!(" {} ", shown.borrow()[n.parse::<usize>().unwrap() - 1])
                    }
                    None => "un mot de passe".into(),
                }))
            }
        };
        let e = run_command_asking(&["words"], &path, "regtest", None, &person(true)).unwrap_err();
        assert!(e.contains("rien n'a changé"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let out = run_command_asking(&["words"], &path, "regtest", None, &person(false)).unwrap();
        let noted = shown.borrow().join(" ");
        assert!(!out.contains(&noted[..20]));
        let w = Wallet::load(&path, "regtest").unwrap();
        let address = w.address(w.given().end - 1);
        assert!(out.contains(&address), "{out}");
        // Revoir les mots : les mêmes.
        run_command_asking(&["words"], &path, "regtest", None, &person(false)).unwrap();
        assert_eq!(shown.borrow().join(" "), noted);

        // Sur une autre machine, mot par mot, avec une faute reprise.
        let node = MockNode {
            unspent: json!([coin(&w, w.given().end - 1, 3 * COIN, false, 9)]),
            sent: RefCell::new(vec![]),
        };
        let mistakes = std::cell::Cell::new(1);
        let other = |q: &str| -> Result<Password, String> {
            let Some(rest) = q.split_once("ot n° ") else {
                return Ok(Zeroizing::new("nouveau secret".into()));
            };
            let n: String = rest.1.chars().take_while(char::is_ascii_digit).collect();
            if n == "5" && mistakes.replace(0) == 1 {
                return Ok(Zeroizing::new("chaussette".into()));
            }
            Ok(Zeroizing::new(
                shown.borrow()[n.parse::<usize>().unwrap() - 1].clone(),
            ))
        };
        let path2 = dir.join("autre.json");
        let out = run_command_asking(&["restore"], &path2, "regtest", Some(&node), &other).unwrap();
        assert!(out.contains("disponible    : 3.00000000"), "{out}");
        assert_eq!(mistakes.get(), 0);
        let e = run_command_asking(&["restore"], &path2, "regtest", Some(&node), &other);
        assert!(e.unwrap_err().contains("existe déjà"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn node_with(coins: Value) -> MockNode {
        MockNode {
            unspent: coins,
            sent: RefCell::new(vec![]),
        }
    }

    /// Nœud qui répond autre chose à `getblockchaininfo` et `getconnectioncount`.
    struct StateNode(MockNode, Value, u64);
    impl NodeRpc for StateNode {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "getblockchaininfo" => Ok(self.1.clone()),
                "getconnectioncount" => Ok(json!(self.2)),
                _ => self.0.call(method, params),
            }
        }
    }

    #[test]
    fn restore_refuses_a_node_that_cannot_know() {
        let dir = temp_dir("restore-node");
        let path = dir.join("wallet.json");
        for (chain, blocks, late, peers, ok) in [
            ("testnet", 9, false, 3, false),
            ("main", 0, false, 3, false),
            ("main", 9, true, 3, false),
            ("main", 9, false, 0, false),
            ("main", 9, false, 1, true),
        ] {
            let info = json!({"chain": chain, "blocks": blocks, "initialblockdownload": late});
            let node = StateNode(node_with(json!([])), info, peers);
            let r = Wallet::restore(&path, "main", entropy(7), "un mot de passe", &node);
            assert_eq!(r.is_ok(), ok, "{chain} {blocks} {late} {peers}");
            assert_eq!(path.exists(), ok);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_and_search_go_far() {
        let dir = temp_dir("restore-far");
        let path = dir.join("wallet.json");
        let mut all = Wallet::from_secrets("regtest", vec![]).unwrap();
        all.add_keys(words::keys(&entropy(7), "regtest", 0, 0..12_000).unwrap());
        // Après 4 000 envois, la seule pièce est loin.
        let node = node_with(json!([coin(&all, 4_000, COIN, false, 9)]));
        let mut w =
            Wallet::restore(&path, "regtest", entropy(7), "un mot de passe", &node).unwrap();
        assert_eq!(w.balance(&node).unwrap().available, COIN);
        // Trop loin pour la première recherche, pas pour la seconde ; sans résultat, rien ne change.
        let before = std::fs::read(&path).unwrap();
        assert_eq!(w.search_more(&path, &node), Ok(0));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let far = node_with(json!([coin(&all, 11_900, 2 * COIN, false, 9)]));
        assert_eq!(w.balance(&far).unwrap().available, 0);
        assert_eq!(w.search_more(&path, &far), Ok(1));
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.unlock("un mot de passe").unwrap();
        assert_eq!(w.balance(&far).unwrap().available, 2 * COIN);
        assert_eq!(w.keys[11_900], all.keys[11_900]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moving_takes_only_uncovered_coins() {
        let dir = temp_dir("move");
        let path = dir.join("wallet.json");
        let (mut w, _) = with_words(&path);
        assert!(!w.words_cover_all());
        w.new_address(&path).unwrap();
        let (old, new) = (w.given().start, w.given().end - 1);
        let node = node_with(json!([
            coin(&w, old, 3 * COIN, false, 9),
            coin(&w, old + 1, 5 * COIN, true, 10),
            coin(&w, new, 50 * COIN, false, 9)
        ]));
        let used = w.key_counts().0;
        let (mut draft, to) = w.prepare_move(&node, &|_| false).unwrap();
        w.finish(&path, &mut draft).unwrap();
        broadcast(&node, &draft.tx).unwrap();
        let tx = &draft.tx;
        assert_eq!(tx.inputs.len(), 1);
        assert_eq!(tx.inputs[0].prevout.vout, old as u32);
        assert_eq!(
            (tx.outputs.len(), tx.outputs[0].value),
            (1, 3 * COIN - draft.fee)
        );
        assert!(draft.fee >= tx.vsize() as i64 && draft.fee < 1_000);
        let flags = crate::script::CONSENSUS_FLAGS;
        assert_eq!(
            crate::script::verify_input(tx, 0, &w.script(old), 3 * COIN, flags),
            Ok(())
        );
        // L'adresse d'arrivée est la dernière donnée : aucune de plus.
        let mut w = Wallet::load(&path, "regtest").unwrap();
        assert_eq!(w.key_counts().0, used);
        assert!(w.in_words(new) && w.address(new) == to);
        assert_ne!(w.new_address(&path).unwrap(), to);
        // Tout est couvert, ou en maturation : rien à déplacer.
        let rest = node_with(json!([
            coin(&w, new, COIN, false, 9),
            coin(&w, old, COIN, true, 5)
        ]));
        assert!(w.prepare_move(&rest, &|_| false).is_err());

        // Aucune adresse des mots encore donnée : la première est prise, et enregistrée.
        let dir2 = temp_dir("move-first");
        let path2 = dir2.join("wallet.json");
        create_wallet(&path2, "regtest").unwrap();
        let mut f = Wallet::load(&path2, "regtest").unwrap();
        f.set_password(&path2, "un mot de passe").unwrap();
        f.new_address(&path2).unwrap();
        f.add_words(&path2, entropy(7)).unwrap();
        let before = f.key_counts().0;
        let node2 = node_with(json!([coin(&f, before - 1, COIN, false, 9)]));
        let (mut draft, to2) = f.prepare_move(&node2, &|_| false).unwrap();
        f.finish(&path2, &mut draft).unwrap();
        let f = Wallet::load(&path2, "regtest").unwrap();
        assert_eq!(f.key_counts().0, before + 1);
        assert!(f.in_words(before) && f.address(before) == to2);
        let _ = std::fs::remove_dir_all(&dir2);

        // Trop de pièces pour une fois : ce qui tient, et le nœud l'accepterait.
        let many: Vec<Value> = (0..2_000u32)
            .map(|i| {
                let mut c = coin(&w, old, COIN, false, 9);
                c["vout"] = json!(i);
                c
            })
            .collect();
        w.unlock("un mot de passe").unwrap();
        let node = node_with(json!(many));
        let (mut draft, _) = w.prepare_move(&node, &|_| false).unwrap();
        w.finish(&path, &mut draft).unwrap();
        assert!(draft.tx.inputs.len() > 1_400 && draft.tx.weight() <= MAX_STANDARD_TX_WEIGHT);
        assert!(draft.fee >= draft.tx.vsize() as i64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Mots créés avant toute adresse : ils suffisent vraiment.
    #[test]
    fn words_cover_all_only_without_older_addresses() {
        let dir = temp_dir("cover-all");
        let path = dir.join("wallet.json");
        create_wallet(&path, "regtest").unwrap();
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.set_password(&path, "un mot de passe").unwrap();
        w.add_words(&path, entropy(7)).unwrap();
        w.new_address(&path).unwrap();
        assert!(Wallet::load(&path, "regtest").unwrap().words_cover_all());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_refuses_a_bad_node_and_a_second_move_is_explained() {
        let dir = temp_dir("search-node");
        let path = dir.join("wallet.json");
        let (mut w, _) = with_words(&path);
        let info = json!({"chain": "testnet", "blocks": 9, "initialblockdownload": false});
        let node = StateNode(node_with(json!([])), info, 3);
        assert!(w
            .search_more(&path, &node)
            .unwrap_err()
            .contains("autre réseau"));
        let tx = Transaction {
            version: 2,
            inputs: vec![],
            outputs: vec![],
            witnesses: vec![],
            lock_time: 0,
        };
        let e = explain(&tx, "transaction refusée : txn-mempool-conflict");
        assert!(e.contains("rien n'a été envoyé") && e.contains("prochain bloc"));
        assert!(explain(&tx, "transaction refusée : x").contains("rien n'a été envoyé"));
        assert!(explain(&tx, "coupure").contains("peut-être parti"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
