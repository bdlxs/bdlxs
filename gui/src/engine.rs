//! Travail du portefeuille, sans affichage : état montré par la fenêtre, commandes, et journal des
//! envois. Tourne dans son propre fil, pour que la fenêtre ne se fige jamais.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use monnaie::header::internal_to_hex;
use monnaie::mining::{from_hex, to_hex};
use monnaie::tx::{OutPoint, Transaction};
use monnaie::wallet::{broadcast, create_wallet, write_private, Draft, NodeRpc, Wallet};
use monnaie::walletlock::{check_new_password, Password, WRONG_PASSWORD};
use serde_json::{json, Value};

const POLL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct Config {
    pub datadir: PathBuf,
    pub rpc_addr: String,
    /// `main` ou `regtest`.
    pub network: &'static str,
}

impl Config {
    pub fn wallet_path(&self) -> PathBuf {
        self.datadir.join("wallet.json")
    }
}

/// Mot de passe tapé : jamais affiché, effacé de la mémoire après usage.
#[derive(Default)]
pub struct Secret(pub Password);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(mot de passe)")
    }
}

#[derive(Debug)]
pub enum Command {
    CreateWallet,
    /// Le mot de passe ne sert que si la réserve d'adresses est vide.
    NewAddress(Secret),
    /// Met ou change le mot de passe ; `old` est ignoré s'il n'y en a pas.
    SetPassword {
        old: Secret,
        new: Secret,
    },
    /// Montant en unités ; frais en unités par vB, ou automatiques.
    Prepare {
        dest: String,
        amount: i64,
        fee_rate: Option<i64>,
    },
    /// Signe et envoie ; mot de passe ignoré s'il n'y en a pas.
    Confirm(Secret),
    Cancel,
    Resend(String),
    Backup(PathBuf),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum WalletState {
    #[default]
    Loading,
    Missing,
    Ready,
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct NodeInfo {
    pub height: u64,
    pub peers: u64,
    pub syncing: bool,
    tip: String,
}

#[derive(Debug, Clone)]
pub struct CoinRow {
    pub txid: String,
    pub address: String,
    pub value: i64,
    pub coinbase: bool,
    pub confirmations: u32,
    pub spendable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SendState {
    Waiting,
    Confirmed,
    /// Pièces dépensées, mais la monnaie rendue n'a pas été vue : rien ne le prouve.
    Likely,
}

#[derive(Debug, Clone)]
pub struct Sent {
    pub txid: String,
    pub dest: String,
    pub amount: i64,
    pub fee: i64,
    pub change: i64,
    pub time: u64,
    pub state: SendState,
    inputs: Vec<OutPoint>,
    raw: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftInfo {
    pub dest: String,
    pub amount: i64,
    pub fee: i64,
}

/// Ce que la fenêtre affiche.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub wallet: WalletState,
    pub node: Option<NodeInfo>,
    pub node_error: String,
    pub available: i64,
    pub maturing: i64,
    /// Monnaie rendue par des envois pas encore confirmés.
    pub returning: i64,
    /// Pièces du portefeuille, les plus récentes d'abord.
    pub coins: Vec<CoinRow>,
    /// Adresses données, les plus récentes d'abord.
    pub addresses: Vec<String>,
    pub sent: Vec<Sent>,
    pub draft: Option<DraftInfo>,
    /// Mot de passe refusé : la fenêtre de confirmation reste ouverte.
    pub draft_error: String,
    pub has_password: bool,
    /// Plus d'adresse d'avance : la suivante demande le mot de passe.
    pub pool_empty: bool,
    /// Les prochaines clés ne sont dans aucune sauvegarde faite d'ici.
    pub backup_needed: bool,
    /// Dernier résultat : réussite ou non, texte.
    pub notice: Option<(bool, String)>,
    pub busy: bool,
}

pub struct Engine {
    config: Config,
    rpc: Box<dyn NodeRpc + Send>,
    view: Arc<Mutex<View>>,
    wallet: Option<Wallet>,
    draft: Option<(Draft, String)>,
    sent: Vec<Sent>,
    /// Clés couvertes par la dernière sauvegarde.
    backed_up: usize,
    /// Bloc pour lequel les pièces ont été lues ; vide : à relire.
    coins_at: String,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Engine {
    pub fn new(config: Config, rpc: Box<dyn NodeRpc + Send>, view: Arc<Mutex<View>>) -> Engine {
        let mut e = Engine {
            config,
            rpc,
            view,
            wallet: None,
            draft: None,
            sent: Vec::new(),
            backed_up: 0,
            coins_at: String::new(),
        };
        if let Err(err) = e.load_log() {
            // Sans le journal, une pièce déjà engagée pourrait resservir : pas de portefeuille.
            e.set(|v| v.wallet = WalletState::Error(err));
        } else {
            e.reload_wallet();
        }
        e
    }

    /// Exécute les commandes et suit le nœud, jusqu'à la fermeture de la fenêtre.
    pub fn run(mut self, commands: Receiver<Command>, repaint: impl Fn()) {
        loop {
            self.refresh();
            repaint();
            match commands.recv_timeout(POLL) {
                Ok(c) => {
                    self.set(|v| v.busy = true);
                    repaint();
                    self.handle(c);
                    self.set(|v| v.busy = false);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn set(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.view.lock().unwrap());
    }

    pub fn handle(&mut self, command: Command) {
        let done = match command {
            Command::CreateWallet => create_wallet(&self.config.wallet_path(), self.config.network)
                .map(|()| "Portefeuille créé. Faites tout de suite une sauvegarde.".to_string()),
            Command::NewAddress(password) => self.new_address(&password),
            Command::SetPassword { old, new } => self.set_password(&old, &new),
            Command::Prepare {
                dest,
                amount,
                fee_rate,
            } => self
                .prepare(&dest, amount, fee_rate)
                .map(|()| String::new()),
            Command::Confirm(password) => self.confirm(&password),
            Command::Cancel => {
                self.drop_draft();
                Ok(String::new())
            }
            Command::Resend(txid) => self.resend(&txid),
            Command::Backup(to) => self.backup(&to),
        };
        self.reload_wallet();
        self.set(|v| {
            v.notice = match done {
                Ok(t) if t.is_empty() => None,
                Ok(t) => Some((true, t)),
                Err(e) => Some((false, e)),
            }
        });
    }

    /// Le portefeuille tel qu'il est sur le disque : la ligne de commande a pu le changer.
    fn fresh_wallet(&self) -> Result<Wallet, String> {
        Wallet::load(&self.config.wallet_path(), self.config.network)
    }

    fn reload_wallet(&mut self) {
        if !self.config.wallet_path().exists() {
            self.wallet = None;
            self.set(|v| v.wallet = WalletState::Missing);
            return;
        }
        match self.fresh_wallet() {
            Ok(w) => {
                let (used, total) = w.key_counts();
                let known = self.wallet.as_ref().map(|w| w.key_counts());
                if known != Some((used, total)) {
                    let addresses = w.given().rev().map(|i| w.address(i)).collect();
                    self.set(|v| v.addresses = addresses);
                    self.coins_at.clear();
                }
                let backup_needed = used >= self.backed_up;
                let (has_password, pool_empty) = (w.has_password(), w.keypool_empty());
                self.set(|v| {
                    (v.has_password, v.pool_empty) = (has_password, pool_empty);
                    v.wallet = WalletState::Ready;
                    v.backup_needed = backup_needed;
                });
                self.wallet = Some(w);
            }
            Err(e) => {
                self.wallet = None;
                self.set(|v| v.wallet = WalletState::Error(e));
            }
        }
    }

    /// Relit l'état du nœud, et les pièces si un bloc est arrivé.
    pub fn refresh(&mut self) {
        let node = match self.node_info() {
            Ok(n) => n,
            Err(e) => {
                self.set(|v| {
                    v.node = None;
                    v.node_error = e;
                });
                return;
            }
        };
        let tip = node.tip.clone();
        self.set(|v| {
            v.node = Some(node);
            v.node_error.clear();
        });
        // Pendant une synchronisation, le nœud ne donne pas toujours son dernier bloc.
        if tip.is_empty() || tip == self.coins_at {
            return;
        }
        let Some(wallet) = &self.wallet else { return };
        match wallet.coins(&*self.rpc) {
            Ok(mut coins) => {
                self.update_sent(&coins);
                let reserved = self.reserved();
                coins.sort_by_key(|c| std::cmp::Reverse(c.height));
                let wallet = self.wallet.as_ref().unwrap();
                let sum = |ok: bool| {
                    let kept = coins.iter().filter(|c| c.spendable == ok);
                    let free = kept.filter(|c| !reserved.contains(&c.outpoint));
                    free.map(|c| c.value).sum()
                };
                let waiting = self.sent.iter().filter(|s| s.state == SendState::Waiting);
                let returning = waiting.map(|s| s.change).sum();
                let (available, maturing) = (sum(true), sum(false));
                let rows = coins
                    .iter()
                    .map(|c| CoinRow {
                        txid: internal_to_hex(&c.outpoint.txid),
                        address: wallet.address(c.key),
                        value: c.value,
                        coinbase: c.coinbase,
                        confirmations: c.confirmations,
                        spendable: c.spendable,
                    })
                    .collect();
                let sent = self.sent.iter().rev().cloned().collect();
                self.set(|v| {
                    (v.available, v.maturing, v.returning) = (available, maturing, returning);
                    v.coins = rows;
                    v.sent = sent;
                });
                self.coins_at = tip;
            }
            Err(e) => self.set(|v| v.node_error = e),
        }
    }

    fn node_info(&self) -> Result<NodeInfo, String> {
        let i = self.rpc.call("getblockchaininfo", json!([]))?;
        let chain = i["chain"].as_str().unwrap_or("?");
        if chain != self.config.network {
            return Err(format!(
                "ce nœud est sur le réseau {chain}, pas {}",
                self.config.network
            ));
        }
        let peers = self.rpc.call("getconnectioncount", json!([]))?;
        Ok(NodeInfo {
            height: i["blocks"].as_u64().unwrap_or(0),
            peers: peers.as_u64().unwrap_or(0),
            syncing: i["initialblockdownload"] == true,
            tip: i["bestblockhash"].as_str().unwrap_or("").to_string(),
        })
    }

    /// Pièces déjà prises par un envoi en attente.
    fn reserved(&self) -> Vec<OutPoint> {
        self.sent
            .iter()
            .filter(|s| s.state == SendState::Waiting)
            .flat_map(|s| s.inputs.iter().cloned())
            .collect()
    }

    /// Un envoi est confirmé quand ses pièces ont quitté la chaîne.
    fn update_sent(&mut self, coins: &[monnaie::wallet::Coin]) {
        let mut changed = false;
        for s in &mut self.sent {
            if s.state == SendState::Confirmed {
                continue;
            }
            let waiting = coins.iter().any(|c| s.inputs.contains(&c.outpoint));
            let returned = coins
                .iter()
                .any(|c| internal_to_hex(&c.outpoint.txid) == s.txid);
            let state = match (returned, waiting) {
                (true, _) => SendState::Confirmed,
                (false, true) => SendState::Waiting,
                (false, false) => SendState::Likely,
            };
            changed |= state != s.state;
            s.state = state;
        }
        if changed {
            if let Err(e) = self.save_log() {
                self.set(|v| v.notice = Some((false, e)));
            }
        }
    }

    fn drop_draft(&mut self) {
        self.draft = None;
        self.set(|v| {
            v.draft = None;
            v.draft_error.clear();
        });
    }

    fn new_address(&mut self, password: &Secret) -> Result<String, String> {
        let mut w = self.fresh_wallet()?;
        if w.keypool_empty() {
            w.unlock(&password.0)?;
        }
        w.new_address(&self.config.wallet_path())?;
        Ok("Nouvelle adresse créée.".into())
    }

    fn set_password(&mut self, old: &Secret, new: &Secret) -> Result<String, String> {
        check_new_password(&new.0)?;
        self.drop_draft();
        let mut w = self.fresh_wallet()?;
        w.unlock(&old.0)?;
        w.set_password(&self.config.wallet_path(), &new.0)?;
        // Les sauvegardes d'avant n'ont ni les nouvelles clés, ni le nouveau mot de passe.
        self.backed_up = 0;
        self.save_log()?;
        Ok("Mot de passe enregistré. Faites tout de suite une nouvelle sauvegarde.".into())
    }

    fn prepare(&mut self, dest: &str, amount: i64, fee_rate: Option<i64>) -> Result<(), String> {
        self.drop_draft();
        if self.node_info()?.syncing {
            return Err("le nœud n'est pas à jour : attendez la fin de la synchronisation".into());
        }
        // État des envois en attente et pièces : à jour avant de choisir.
        self.coins_at.clear();
        self.refresh();
        let wallet = self.fresh_wallet()?;
        let reserved = self.reserved();
        let rate = fee_rate.map(|r| r * 1000);
        let draft = wallet.prepare(&*self.rpc, dest, amount, rate, &|o| reserved.contains(o));
        let draft = draft.map_err(|e| {
            if reserved.is_empty() {
                e
            } else {
                format!("{e} ; des pièces sont prises par un envoi en attente de confirmation")
            }
        })?;
        let info = DraftInfo {
            dest: dest.to_string(),
            amount: draft.amount,
            fee: draft.fee,
        };
        self.draft = Some((draft, dest.to_string()));
        self.set(|v| v.draft = Some(info));
        Ok(())
    }

    fn confirm(&mut self, password: &Secret) -> Result<String, String> {
        if self.draft.is_none() {
            return Err("aucun envoi préparé".into());
        }
        let mut wallet = self.fresh_wallet()?;
        match wallet.unlock(&password.0) {
            // Faute de frappe : l'envoi préparé reste là.
            Err(e) if e == WRONG_PASSWORD => {
                self.set(|v| v.draft_error = "Mot de passe incorrect.".into());
                return Ok(String::new());
            }
            r => r?,
        }
        let (mut draft, dest) = self.draft.take().unwrap();
        self.drop_draft();
        wallet.finish(&self.config.wallet_path(), &mut draft)?;
        let txid = internal_to_hex(&draft.tx.txid());
        // Noté avant l'envoi : si la réponse se perd, ses pièces ne serviront pas deux fois.
        self.sent.push(Sent {
            txid: txid.clone(),
            dest,
            amount: draft.amount,
            fee: draft.fee,
            change: draft.change,
            time: now(),
            state: SendState::Waiting,
            inputs: draft.tx.inputs.iter().map(|i| i.prevout.clone()).collect(),
            raw: to_hex(&draft.tx.serialize(true)),
        });
        if let Err(e) = self.save_log() {
            self.sent.pop();
            return Err(format!("rien n'a été envoyé : {e}"));
        }
        self.coins_at.clear();
        match broadcast(&*self.rpc, &draft.tx) {
            Ok(_) => Ok("Envoi transmis au réseau. Il sera confirmé dans un prochain bloc.".into()),
            Err(e) if e.contains(REFUSED) => {
                self.sent.pop();
                self.save_log()?;
                Err(format!("rien n'a été envoyé : {e}"))
            }
            Err(e) => Err(format!(
                "réponse du nœud perdue, l'envoi est peut-être parti : voir Transactions ({e})"
            )),
        }
    }

    fn resend(&mut self, txid: &str) -> Result<String, String> {
        let s = self.sent.iter().find(|s| s.txid == txid);
        let raw = &s.ok_or("envoi inconnu")?.raw;
        let tx = from_hex(raw).and_then(|b| Transaction::from_bytes(&b).ok());
        broadcast(&*self.rpc, &tx.ok_or("envoi illisible dans le journal")?)?;
        Ok("Envoi transmis de nouveau au réseau.".into())
    }

    fn backup(&mut self, to: &Path) -> Result<String, String> {
        let content = std::fs::read(self.config.wallet_path())
            .map_err(|e| format!("portefeuille illisible : {e}"))?;
        if to.exists() {
            return Err(format!(
                "{} existe déjà : choisissez un autre nom",
                to.display()
            ));
        }
        write_private(to, &content, true)?;
        let copy = Wallet::load(to, self.config.network)?;
        self.backed_up = copy.key_counts().1;
        self.save_log()?;
        Ok(format!("Sauvegarde faite et vérifiée : {}", to.display()))
    }

    fn log_path(&self) -> PathBuf {
        self.config.datadir.join("wallet-gui.json")
    }

    fn save_log(&self) -> Result<(), String> {
        let sent: Vec<Value> = self
            .sent
            .iter()
            .map(|s| {
                let inputs = s.inputs.iter();
                let inputs: Vec<Value> = inputs
                    .map(|o| json!([internal_to_hex(&o.txid), o.vout]))
                    .collect();
                json!({"txid": s.txid, "dest": s.dest, "amount": s.amount, "fee": s.fee,
                    "change": s.change, "time": s.time, "inputs": inputs, "raw": s.raw,
                    "confirmed": s.state == SendState::Confirmed})
            })
            .collect();
        let content = json!({"version": 1, "network": self.config.network,
            "backed_up": self.backed_up, "sent": sent});
        write_private(&self.log_path(), content.to_string().as_bytes(), false)
    }

    fn load_log(&mut self) -> Result<(), String> {
        let path = self.log_path();
        let bad = |e: String| format!("{} : {e}", path.display());
        let raw = match std::fs::read(&path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(bad(e.to_string())),
        };
        let v: Value = serde_json::from_slice(&raw).map_err(|e| bad(e.to_string()))?;
        if v["version"] != 1 || v["network"] != self.config.network {
            return Err(bad("autre version ou autre réseau".into()));
        }
        self.backed_up = v["backed_up"].as_u64().unwrap_or(0) as usize;
        let sent = v["sent"].as_array().and_then(|l| {
            l.iter()
                .map(|s| {
                    let inputs = s["inputs"].as_array()?.iter().map(|o| {
                        Some(OutPoint {
                            txid: monnaie::header::hex_to_internal(
                                o[0].as_str().filter(|t| t.len() == 64)?,
                            ),
                            vout: o[1].as_u64()? as u32,
                        })
                    });
                    Some(Sent {
                        txid: s["txid"].as_str()?.into(),
                        dest: s["dest"].as_str()?.into(),
                        amount: s["amount"].as_i64()?,
                        fee: s["fee"].as_i64()?,
                        change: s["change"].as_i64()?,
                        time: s["time"].as_u64()?,
                        state: if s["confirmed"] == true {
                            SendState::Confirmed
                        } else {
                            SendState::Waiting
                        },
                        inputs: inputs.collect::<Option<_>>()?,
                        raw: s["raw"].as_str()?.into(),
                    })
                })
                .collect::<Option<Vec<Sent>>>()
        });
        self.sent = sent.ok_or_else(|| bad("journal des envois illisible".into()))?;
        let shown = self.sent.iter().rev().cloned().collect();
        self.set(|v| v.sent = shown);
        Ok(())
    }
}

/// Refus net du nœud (`sendrawtransaction`), par opposition à une réponse perdue.
const REFUSED: &str = "transaction refusée";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use monnaie::params::COIN;
    use monnaie::rpc_client::{RpcClient, RpcConfig};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Vrai nœud regtest dans le programme de test, avec son RPC ; rend l'adresse du RPC.
    pub fn node(dir: &Path) -> String {
        static PORT: AtomicU32 = AtomicU32::new(0);
        monnaie::params::select(monnaie::params::Network::Regtest);
        let port = 21_000 + std::process::id() % 20_000 + PORT.fetch_add(1, Ordering::Relaxed);
        let addr = format!("127.0.0.1:{port}");
        let node = Arc::new(Mutex::new(monnaie::node::open_node(dir).unwrap()));
        let listen = addr.clone();
        std::thread::spawn(move || monnaie::mining::serve_rpc(&listen, node).unwrap());
        for _ in 0..100 {
            if std::net::TcpStream::connect(&addr).is_ok() {
                return addr;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("RPC du nœud de test injoignable");
    }

    pub fn client(addr: &str) -> RpcClient {
        RpcClient::new(RpcConfig {
            addr: addr.into(),
            user: String::new(),
            pass: String::new(),
        })
    }

    pub fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bdlxs-gui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    pub fn config(dir: &Path, addr: &str) -> Config {
        Config {
            datadir: dir.into(),
            rpc_addr: addr.into(),
            network: "regtest",
        }
    }

    fn engine(dir: &Path, addr: &str) -> (Engine, Arc<Mutex<View>>) {
        let view = Arc::new(Mutex::new(View::default()));
        let e = Engine::new(config(dir, addr), Box::new(client(addr)), view.clone());
        (e, view)
    }

    fn step(e: &mut Engine, v: &Arc<Mutex<View>>, c: Command) -> View {
        e.handle(c);
        e.refresh();
        v.lock().unwrap().clone()
    }

    fn pay(dest: &str, amount: i64) -> Command {
        Command::Prepare {
            dest: dest.into(),
            amount,
            fee_rate: None,
        }
    }

    const ELSEWHERE: [u8; 20] = [7; 20];

    #[test]
    fn wallet_life_on_a_real_node() {
        let dir = temp_dir("life");
        let addr = node(&dir.join("noeud"));
        let elsewhere = monnaie::address::p2wpkh_address(&ELSEWHERE);
        let (mut e, v) = engine(&dir, &addr);
        assert_eq!(v.lock().unwrap().wallet, WalletState::Missing);
        let s = step(&mut e, &v, Command::CreateWallet);
        assert_eq!(s.wallet, WalletState::Ready);
        assert!(s.backup_needed);

        // Sauvegarde : jamais par-dessus un fichier existant.
        let copy = dir.join("copie.json");
        let s = step(&mut e, &v, Command::Backup(copy.clone()));
        assert!(s.notice.unwrap().0 && !s.backup_needed);
        let s = step(&mut e, &v, Command::Backup(copy));
        assert!(!s.notice.unwrap().0);

        let s = step(&mut e, &v, Command::NewAddress(Secret::default()));
        let mine = s.addresses[0].clone();
        let mine_blocks =
            |n: u64, to: &str| client(&addr).call("generate", json!([n, to])).unwrap();
        mine_blocks(1, &mine);
        mine_blocks(100, &elsewhere);
        e.refresh();
        let s = v.lock().unwrap().clone();
        let reward = s.available;
        assert!(reward > 2 * COIN && s.coins.len() == 1 && s.coins[0].coinbase);

        // Préparer n'envoie rien ; annuler ne laisse rien.
        let s = step(&mut e, &v, pay(&elsewhere, COIN));
        let fee = s.draft.clone().unwrap().fee;
        assert!(fee > 0 && s.sent.is_empty());
        let s = step(&mut e, &v, Command::Cancel);
        assert!(s.draft.is_none() && s.addresses.len() == 1);

        step(&mut e, &v, pay(&elsewhere, COIN));
        let s = step(&mut e, &v, Command::Confirm(Secret::default()));
        assert!(s.notice.as_ref().unwrap().0, "{:?}", s.notice);
        assert_eq!(s.sent[0].state, SendState::Waiting);
        assert_eq!((s.available, s.returning), (0, reward - COIN - fee));
        // La pièce engagée ne ressert pas, même après un redémarrage de la fenêtre.
        drop(e);
        let (mut e, v) = engine(&dir, &addr);
        e.refresh();
        let s = step(&mut e, &v, pay(&elsewhere, COIN));
        assert!(s.draft.is_none());
        assert!(s.notice.unwrap().1.contains("attente"));
        let s = step(&mut e, &v, Command::Confirm(Secret::default()));
        assert!(!s.notice.unwrap().0, "rien à confirmer");

        mine_blocks(1, &elsewhere);
        e.refresh();
        let s = v.lock().unwrap().clone();
        assert_eq!(s.sent[0].state, SendState::Confirmed);
        assert_eq!((s.available, s.returning), (reward - COIN - fee, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nœud qui accepte l'envoi mais dont la réponse se perd, ou qui le refuse.
    struct Faulty(RpcClient, &'static str);

    impl NodeRpc for Faulty {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            if method == "sendrawtransaction" {
                return Err(self.1.into());
            }
            self.0.call(method, params)
        }
    }

    #[test]
    fn lost_answer_keeps_the_coins_reserved_but_a_refusal_frees_them() {
        for (error, kept) in [
            ("RPC status: délai dépassé", 1),
            ("transaction refusée : test", 0),
        ] {
            let dir = temp_dir(&format!("lost{kept}"));
            let addr = node(&dir.join("noeud"));
            let elsewhere = monnaie::address::p2wpkh_address(&ELSEWHERE);
            let (mut e, v) = engine(&dir, &addr);
            step(&mut e, &v, Command::CreateWallet);
            let mine =
                step(&mut e, &v, Command::NewAddress(Secret::default())).addresses[0].clone();
            for (n, to) in [(1, &mine), (100, &elsewhere)] {
                client(&addr).call("generate", json!([n, to])).unwrap();
            }
            e.rpc = Box::new(Faulty(client(&addr), error));
            step(&mut e, &v, pay(&elsewhere, COIN));
            let s = step(&mut e, &v, Command::Confirm(Secret::default()));
            assert!(!s.notice.unwrap().0);
            assert_eq!(s.sent.len(), kept, "{error}");
            assert_eq!(s.available == 0, kept == 1);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn wallet_changed_by_the_command_line_stops_a_prepared_send() {
        let dir = temp_dir("cli");
        let addr = node(&dir.join("noeud"));
        let elsewhere = monnaie::address::p2wpkh_address(&ELSEWHERE);
        let (mut e, v) = engine(&dir, &addr);
        step(&mut e, &v, Command::CreateWallet);
        let mine = step(&mut e, &v, Command::NewAddress(Secret::default())).addresses[0].clone();
        for (n, to) in [(1, &mine), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        assert!(step(&mut e, &v, pay(&elsewhere, COIN)).draft.is_some());
        let path = dir.join("wallet.json");
        let mut w = Wallet::load(&path, "regtest").unwrap();
        w.new_address(&path).unwrap();
        let s = step(&mut e, &v, Command::Confirm(Secret::default()));
        assert!(s.notice.unwrap().1.contains("changé") && s.sent.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_log_or_wrong_node_is_reported() {
        let dir = temp_dir("bad");
        let addr = node(&dir.join("noeud"));
        std::fs::write(dir.join("wallet-gui.json"), "{").unwrap();
        let (_, v) = engine(&dir, &addr);
        assert!(matches!(v.lock().unwrap().wallet, WalletState::Error(_)));
        std::fs::remove_file(dir.join("wallet-gui.json")).unwrap();
        let (mut e, v) = engine(&dir, &addr);
        e.config.network = "main";
        e.refresh();
        assert!(v.lock().unwrap().node_error.contains("regtest"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pass(s: &str) -> Secret {
        Secret(Password::new(s.into()))
    }

    #[test]
    fn password_protects_sending_only() {
        let dir = temp_dir("pass");
        let addr = node(&dir.join("noeud"));
        let elsewhere = monnaie::address::p2wpkh_address(&ELSEWHERE);
        let (mut e, v) = engine(&dir, &addr);
        step(&mut e, &v, Command::CreateWallet);
        let mine = step(&mut e, &v, Command::NewAddress(pass(""))).addresses[0].clone();
        for (n, to) in [(1, &mine), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        assert!(!step(&mut e, &v, Command::Backup(dir.join("a.json"))).backup_needed);
        let set = |old: &str, new: &str| Command::SetPassword {
            old: pass(old),
            new: pass(new),
        };
        let s = step(&mut e, &v, set("", "court"));
        assert!(!s.has_password && !s.notice.unwrap().0);
        let s = step(&mut e, &v, set("", "un bon mot de passe"));
        assert!(s.has_password && s.backup_needed && s.notice.unwrap().0);
        assert_eq!(s.addresses, [mine.clone()]);
        assert!(s.available > COIN, "solde visible sans mot de passe");
        assert!(!step(&mut e, &v, Command::Backup(dir.join("b.json"))).backup_needed);
        assert_eq!(
            step(&mut e, &v, Command::NewAddress(pass("")))
                .addresses
                .len(),
            2
        );

        assert!(step(&mut e, &v, pay(&elsewhere, COIN)).draft.is_some());
        let s = step(&mut e, &v, Command::Confirm(pass("faute de frappe")));
        assert!(s.draft.is_some() && !s.draft_error.is_empty() && s.sent.is_empty());
        let s = step(&mut e, &v, Command::Confirm(pass("un bon mot de passe")));
        assert!(s.draft.is_none() && s.draft_error.is_empty());
        assert_eq!(s.sent[0].state, SendState::Waiting);
        client(&addr)
            .call("generate", json!([1, elsewhere]))
            .unwrap();
        e.refresh();
        assert_eq!(v.lock().unwrap().sent[0].state, SendState::Confirmed);

        assert!(
            !step(&mut e, &v, set("faux mot de passe", "encore un autre"))
                .notice
                .unwrap()
                .0
        );
        let s = step(&mut e, &v, set("un bon mot de passe", "encore un autre"));
        assert!(s.notice.unwrap().0 && s.backup_needed);
        assert_eq!(
            format!("{:?}", set("secret1", "secret2"))
                .matches("secret")
                .count(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
