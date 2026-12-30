//! Travail du portefeuille, sans affichage : état montré par la fenêtre, commandes, et journal des
//! envois. Tourne dans son propre fil, pour que la fenêtre ne se fige jamais.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use monnaie::header::internal_to_hex;
use monnaie::mining::{from_hex, to_hex};
use monnaie::tx::{OutPoint, Transaction};
use monnaie::wallet::{broadcast, create_wallet, write_private, Draft, NodeRpc, Wallet, REFUSED};
use monnaie::walletlock::{check_new_password, Password, WRONG_PASSWORD};
use monnaie::words::Entropy;
use serde_json::{json, Value};

const UNSAVED: &str =
    "Ces 24 mots n'ont PAS été enregistrés : si vous les avez écrits, jetez la feuille.";
const POLL: Duration = Duration::from_secs(3);

/// Quand lancer un nœud avec la fenêtre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OwnNode {
    /// Si aucun ne répond déjà sur cette machine.
    IfNone,
    Always,
    Never,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub own_node: OwnNode,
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

/// Les 24 mots à l'écran : jamais dans un message d'erreur ni un journal.
#[derive(Clone)]
pub struct WordsShown {
    pub text: Arc<Password>,
    /// Pas encore enregistrés : places à redonner pour prouver qu'ils sont écrits.
    pub quiz: Option<[usize; 3]>,
    pub error: String,
}

impl std::fmt::Debug for WordsShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(24 mots)")
    }
}

#[derive(Debug)]
pub enum Command {
    CreateWallet,
    /// Refait un portefeuille depuis ses 24 mots, avec un nouveau mot de passe.
    Restore {
        words: Secret,
        password: Secret,
    },
    /// Montre les 24 mots, ou en propose s'il n'y en a pas encore.
    ShowWords(Secret),
    /// Les trois mots demandés : s'ils sont bons, les 24 mots sont enregistrés.
    SaveWords([Secret; 3]),
    HideWords,
    /// Prépare le déplacement des pièces hors de la chaîne 0.
    MoveCoins,
    /// Cherche des pièces bien plus loin dans la suite des 24 mots.
    SearchMore(Secret),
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

#[derive(Debug, Clone, Default)]
pub struct PoolInfo {
    /// Adresse de cet ordinateur sur le réseau de la maison.
    pub lan: Option<String>,
    pub workers: u64,
    pub blocks: u64,
}

#[derive(Debug, Clone)]
pub struct CoinRow {
    pub txid: String,
    pub vout: u32,
    pub address: String,
    pub value: i64,
    pub coinbase: bool,
    pub confirmations: u32,
    pub spendable: bool,
    /// Voir `Coin::is_final`.
    pub is_final: Option<bool>,
    pub height: u32,
    /// Heure du bloc, lue après les pièces.
    pub time: Option<u64>,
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
    /// Vers une adresse de ce portefeuille.
    pub own: bool,
}

/// Ce que la fenêtre affiche.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub wallet: WalletState,
    pub node: Option<NodeInfo>,
    pub node_error: String,
    /// Nœud lancé par cette fenêtre : pourquoi il s'est arrêté, ou vide. `None` : un autre nœud.
    pub own_node: Option<String>,
    /// Pool ouverte sur ce nœud.
    pub pool: Option<PoolInfo>,
    pub pool_error: String,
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
    pub has_words: bool,
    /// Valeur des pièces hors de la chaîne 0 ; absente tant qu'elles ne sont pas lues.
    pub uncovered: Option<i64>,
    /// Dont celles qui peuvent être déplacées maintenant.
    pub movable: i64,
    /// Aucune adresse donnée n'est hors des 24 mots.
    pub words_cover_all: bool,
    /// Parmi `addresses`, les premières viennent des 24 mots.
    pub covered_addresses: usize,
    pub words: Option<WordsShown>,
    pub words_error: String,
    /// Plus d'adresse d'avance : la suivante demande le mot de passe.
    pub pool_empty: bool,
    /// Les prochaines clés ne sont dans aucune sauvegarde faite d'ici.
    pub backup_needed: bool,
    /// Dernière copie automatique vers un autre ordinateur.
    pub auto_copy: Option<u64>,
    /// Dernier résultat : réussite ou non, texte.
    pub notice: Option<(bool, String)>,
    pub busy: bool,
    /// Le dernier envoi confirmé n'est pas parti : le formulaire reste rempli.
    pub unsent: bool,
}

pub struct Engine {
    config: Config,
    rpc: Box<dyn NodeRpc + Send>,
    view: Arc<Mutex<View>>,
    wallet: Option<Wallet>,
    draft: Option<(Draft, String)>,
    /// 24 mots neufs, pas encore enregistrés, et le mot de passe donné pour les voir.
    new_words: Option<(Entropy, Secret)>,
    sent: Vec<Sent>,
    /// Clés couvertes par la dernière sauvegarde : combien, et leur empreinte
    /// (`Wallet::fingerprint`), qui change avec le portefeuille ou le mot de passe.
    backed_up: (usize, String),
    /// Bloc pour lequel les pièces ont été lues ; vide : à relire.
    coins_at: String,
    /// Dernière marque de copie automatique lue.
    copy_mark: Option<SystemTime>,
    /// Heures des blocs déjà lues, par hauteur.
    times: HashMap<u32, u64>,
}

/// Le disque d'un fichier : son numéro, ou sa lettre sous Windows.
#[cfg(unix)]
fn disk(p: &Path) -> Option<u64> {
    std::fs::metadata(p)
        .map(|m| std::os::unix::fs::MetadataExt::dev(&m))
        .ok()
}

#[cfg(windows)]
fn disk(p: &Path) -> Option<std::ffi::OsString> {
    let full = p.canonicalize().ok()?;
    Some(full.components().next()?.as_os_str().to_owned())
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
            new_words: None,
            sent: Vec::new(),
            backed_up: (0, String::new()),
            coins_at: String::new(),
            copy_mark: None,
            times: HashMap::new(),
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
            Command::Restore { words, password } => self.restore(&words, &password),
            Command::ShowWords(password) => {
                self.hide_words();
                if let Err(e) = self.show_words(password) {
                    self.set(|v| v.words_error = e);
                }
                Ok(String::new())
            }
            Command::SaveWords(answers) => self.save_words(&answers),
            Command::HideWords => {
                let unsaved = self.new_words.is_some();
                self.hide_words();
                match unsaved {
                    true => Err(UNSAVED.into()),
                    false => Ok(String::new()),
                }
            }
            Command::MoveCoins => self.prepare_move().map(|()| String::new()),
            Command::SearchMore(password) => self.search_more(&password),
            Command::NewAddress(password) => self.new_address(&password),
            Command::SetPassword { old, new } => self.set_password(&old, &new),
            Command::Prepare {
                dest,
                amount,
                fee_rate,
            } => self
                .prepare(&dest, amount, fee_rate)
                .map(|()| String::new()),
            Command::Confirm(password) => {
                let before = self.sent.len();
                let done = self.confirm(&password);
                let unsent = self.sent.len() == before;
                self.set(|v| v.unsent = unsent);
                done
            }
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
                let (count, keys) = &self.backed_up;
                let backup_needed = used >= *count || w.fingerprint(*count) != *keys;
                let (has_password, pool_empty) = (w.has_password(), w.keypool_empty());
                let (has_words, cover_all) = (w.has_words(), w.words_cover_all());
                let covered = w.given().filter(|i| w.in_words(*i)).count();
                self.set(|v| {
                    (v.words_cover_all, v.covered_addresses) = (cover_all, covered);
                    v.has_words = has_words;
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

    /// Un autre ordinateur copie `wallet.json`, vérifie sa copie, puis laisse ici l'empreinte de ce
    /// qu'il a (`copie-ailleurs`, double SHA-256) : la sauvegarde est faite, sans un clic.
    fn read_copy_mark(&mut self) {
        let mark = self.config.datadir.join("copie-ailleurs");
        let Ok(time) = std::fs::metadata(&mark).and_then(|m| m.modified()) else {
            return;
        };
        if self.copy_mark == Some(time) {
            return;
        }
        let hash = || {
            let content = std::fs::read(self.config.wallet_path()).ok()?;
            Some(internal_to_hex(&monnaie::header::sha256d(&content)))
        };
        let copied = std::fs::read_to_string(&mark).unwrap_or_default();
        let same = || hash().is_some_and(|h| h == copied.trim());
        // Relu après le chargement : le fichier a pu changer entre-temps.
        let wallet = same()
            .then(|| self.fresh_wallet().ok())
            .flatten()
            .filter(|_| same());
        self.copy_mark = Some(time);
        let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.set(|v| v.auto_copy = Some(seconds));
        if let Some(w) = wallet {
            let count = w.key_counts().1;
            let covered = (count, w.fingerprint(count));
            if self.backed_up != covered {
                self.backed_up = covered;
                let _ = self.save_log();
                self.reload_wallet();
            }
        }
    }

    /// Relit l'état du nœud, et les pièces si un bloc est arrivé.
    pub fn refresh(&mut self) {
        self.read_copy_mark();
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
        if self.view.lock().unwrap().pool.is_some() {
            if let Ok(stats) = self.rpc.call("getpoolstats", json!([])) {
                let workers = stats["workers"].as_u64().unwrap_or(0);
                let blocks = stats["found"].as_u64().unwrap_or(0);
                self.set(|v| {
                    if let Some(p) = &mut v.pool {
                        (p.workers, p.blocks) = (workers, blocks);
                    }
                });
            }
        }
        let (tip, height) = (node.tip.clone(), node.height);
        self.set(|v| {
            v.node = Some(node);
            v.node_error.clear();
        });
        // Pendant une synchronisation, le nœud ne donne pas toujours son dernier bloc.
        if tip.is_empty() || tip == self.coins_at {
            self.read_times();
            return;
        }
        // Les derniers blocs peuvent encore être remplacés.
        self.times.retain(|h, _| u64::from(*h) + 20 < height);
        let Some(wallet) = &self.wallet else { return };
        match wallet.coins(&*self.rpc) {
            Ok(mut coins) => {
                self.update_sent(&coins);
                let reserved = self.reserved();
                coins.sort_by_key(|c| std::cmp::Reverse(c.height));
                let wallet = self.wallet.as_ref().unwrap();
                let old = || coins.iter().filter(|c| !wallet.in_words(c.key));
                let uncovered = old().map(|c| c.value).sum();
                let movable = old().filter(|c| c.spendable && !reserved.contains(&c.outpoint));
                let movable = movable.map(|c| c.value).sum();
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
                        vout: c.outpoint.vout,
                        address: wallet.address(c.key),
                        value: c.value,
                        coinbase: c.coinbase,
                        confirmations: c.confirmations,
                        spendable: c.spendable,
                        is_final: c.is_final,
                        height: c.height,
                        time: self.times.get(&c.height).copied(),
                    })
                    .collect();
                let sent = self.sent.iter().rev().cloned().collect();
                self.set(|v| {
                    (v.available, v.maturing, v.returning) = (available, maturing, returning);
                    v.coins = rows;
                    (v.uncovered, v.movable) = (Some(uncovered), movable);
                    v.sent = sent;
                });
                self.coins_at = tip;
                self.read_times();
            }
            Err(e) => self.set(|v| v.node_error = e),
        }
    }

    /// Heures des blocs où sont les pièces, quelques pages à la fois : le nœud sert aussi le minage.
    fn read_times(&mut self) {
        let missing = |v: &View| v.coins.iter().find(|c| c.time.is_none()).map(|c| c.height);
        for _ in 0..4 {
            let Some(top) = missing(&self.view.lock().unwrap()) else {
                return;
            };
            let Ok(list) = self.rpc.call("getblocks", json!([top, 50])) else {
                return;
            };
            for b in list.as_array().into_iter().flatten() {
                if let (Some(h), Some(t)) = (b["height"].as_u64(), b["time"].as_u64()) {
                    self.times.insert(h as u32, t);
                }
            }
            if !self.times.contains_key(&top) {
                return;
            }
            let mut view = self.view.lock().unwrap();
            for c in &mut view.coins {
                c.time = c.time.or(self.times.get(&c.height).copied());
            }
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

    /// Un envoi est confirmé quand une de ses sorties revient au portefeuille ; il ne l'est plus si
    /// ses pièces réapparaissent (blocs remplacés par d'autres).
    fn update_sent(&mut self, coins: &[monnaie::wallet::Coin]) {
        let mut changed = false;
        let unspent: HashSet<&OutPoint> = coins.iter().map(|c| &c.outpoint).collect();
        let txids: HashSet<String> = coins
            .iter()
            .map(|c| internal_to_hex(&c.outpoint.txid))
            .collect();
        for s in &mut self.sent {
            let waiting = s.inputs.iter().any(|i| unspent.contains(i));
            let state = match (txids.contains(&s.txid), waiting) {
                (true, _) => SendState::Confirmed,
                (false, true) => SendState::Waiting,
                (false, false) if s.state == SendState::Confirmed => SendState::Confirmed,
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

    fn restore(&mut self, words: &Secret, password: &Secret) -> Result<String, String> {
        let entropy = monnaie::words::read(&words.0)?;
        let path = self.config.wallet_path();
        let w = Wallet::restore(&path, self.config.network, entropy, &password.0, &*self.rpc)?;
        self.coins_at.clear();
        if w.given().is_empty() && w.coins(&*self.rpc)?.is_empty() {
            return Err(
                "Portefeuille créé, mais aucune pièce n'a été trouvée avec ces mots. Si vous en \
                 attendiez, essayez « Réglages », « Mes 24 mots », puis « Chercher plus loin »."
                    .into(),
            );
        }
        Ok("Portefeuille retrouvé. Vos pièces s'affichent dans un instant.".into())
    }

    fn search_more(&mut self, password: &Secret) -> Result<String, String> {
        if self.node_info()?.syncing {
            return Err("le nœud n'est pas à jour : attendez la fin de la synchronisation".into());
        }
        let mut w = self.fresh_wallet()?;
        w.unlock(&password.0)?;
        let found = w.search_more(&self.config.wallet_path(), &*self.rpc)?;
        self.coins_at.clear();
        Ok(match found {
            0 => "Aucune autre pièce trouvée.".into(),
            n => format!("{n} pièce(s) retrouvée(s)."),
        })
    }

    fn prepare_move(&mut self) -> Result<(), String> {
        self.ready_to_send()?;
        let reserved = self.reserved();
        let wallet = self.fresh_wallet()?;
        let (draft, dest) = wallet.prepare_move(&*self.rpc, &|o| reserved.contains(o))?;
        self.show_draft(draft, dest, true);
        Ok(())
    }

    fn hide_words(&mut self) {
        self.new_words = None;
        self.set(|v| {
            v.words = None;
            v.words_error.clear();
        });
    }

    fn show_words(&mut self, password: Secret) -> Result<(), String> {
        let mut w = self.fresh_wallet()?;
        if !w.has_password() {
            return Err("Mettez d'abord un mot de passe : il protège aussi les 24 mots.".into());
        }
        w.unlock(&password.0)?;
        let (text, quiz) = match w.words() {
            Some(text) => (text, None),
            None => {
                let entropy = Wallet::new_words()?;
                let text = monnaie::words::phrase(&entropy);
                self.new_words = Some((entropy, password));
                (text, Some(monnaie::wallet::quiz()?))
            }
        };
        let text = Arc::new(text);
        self.set(|v| {
            v.words = Some(WordsShown {
                text,
                quiz,
                error: String::new(),
            })
        });
        Ok(())
    }

    fn save_words(&mut self, answers: &[Secret; 3]) -> Result<String, String> {
        let shown = self.view.lock().unwrap().words.clone();
        let Some((shown, quiz)) = shown.and_then(|w| w.quiz.map(|q| (w, q))) else {
            return Ok(String::new());
        };
        let right = quiz.iter().zip(answers).all(|(n, a)| {
            let typed = Password::new(a.0.trim().to_lowercase());
            shown.text.split(' ').nth(*n) == Some(typed.as_str())
        });
        if !right {
            self.set(|v| {
                if let Some(w) = &mut v.words {
                    w.error = "Ce ne sont pas les bons mots. Relisez votre feuille.".into();
                }
            });
            return Ok(String::new());
        }
        self.drop_draft();
        let path = self.config.wallet_path();
        let save = || {
            let (entropy, password) = self.new_words.as_ref().ok_or(UNSAVED)?;
            let mut w = self.fresh_wallet()?;
            w.unlock(&password.0)?;
            w.add_words(&path, entropy.clone())?;
            Ok::<_, String>(w)
        };
        let mut w = match save() {
            Ok(w) => w,
            // Les mots restent à l'écran : la feuille servira au prochain essai.
            Err(e) => {
                self.set(|v| {
                    if let Some(w) = &mut v.words {
                        w.error =
                            format!("PAS enregistrés ({e}). Réessayez ; sinon, jetez la feuille.");
                    }
                });
                return Ok(String::new());
            }
        };
        self.hide_words();
        self.set(|v| v.uncovered = None);
        self.coins_at.clear();
        // Les mots sont enregistrés : une adresse manquée se redemande.
        let _ = w.new_address(&path);
        Ok(if w.words_cover_all() {
            "Vos 24 mots sont enregistrés. Une adresse vous attend dans « Recevoir »."
        } else {
            "Vos 24 mots sont enregistrés. Ils ne couvrent pas les adresses déjà données : prenez la \
             nouvelle, dans « Recevoir », pour vos mineurs et vos prochains paiements."
        }
        .into())
    }

    fn set_password(&mut self, old: &Secret, new: &Secret) -> Result<String, String> {
        check_new_password(&new.0)?;
        self.drop_draft();
        let mut w = self.fresh_wallet()?;
        let first = !w.has_password();
        w.unlock(&old.0)?;
        w.set_password(&self.config.wallet_path(), &new.0)?;
        // Désormais seul le nouveau marche : plus rien ici ne doit ressembler à un échec.
        Ok(if first {
            "Mot de passe enregistré. Faites tout de suite une nouvelle sauvegarde. Les anciennes \
             ne sont pas protégées : envoyez-vous vos pièces à une nouvelle adresse, et minez \
             dessus."
        } else {
            "Le nouveau mot de passe est enregistré, l'ancien ne marche plus. Faites tout de suite \
             une nouvelle sauvegarde : les précédentes gardent l'ancien."
        }
        .into())
    }

    fn ready_to_send(&mut self) -> Result<(), String> {
        self.drop_draft();
        if self.node_info()?.syncing {
            return Err("le nœud n'est pas à jour : attendez la fin de la synchronisation".into());
        }
        // État des envois en attente et pièces : à jour avant de choisir.
        self.coins_at.clear();
        self.refresh();
        Ok(())
    }

    fn show_draft(&mut self, draft: Draft, dest: String, own: bool) {
        let info = DraftInfo {
            dest: dest.clone(),
            amount: draft.amount,
            fee: draft.fee,
            own,
        };
        self.draft = Some((draft, dest));
        self.set(|v| v.draft = Some(info));
    }

    fn prepare(&mut self, dest: &str, amount: i64, fee_rate: Option<i64>) -> Result<(), String> {
        self.ready_to_send()?;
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
        let own = wallet.given().any(|i| wallet.address(i) == dest);
        self.show_draft(draft, dest.to_string(), own);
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
                self.set(|v| {
                    v.draft_error =
                        "Mot de passe incorrect (ou fichier du portefeuille modifié).".into()
                });
                return Ok(String::new());
            }
            r => r?,
        }
        let (mut draft, dest) = self.draft.take().unwrap();
        self.drop_draft();
        wallet.finish(&self.config.wallet_path(), &mut draft)?;
        let txid = internal_to_hex(&draft.tx.txid());
        // Envoyé à soi-même : tout revient au prochain bloc.
        let own = wallet.given().any(|i| wallet.address(i) == dest);
        let returning = draft.change + if own { draft.amount } else { 0 };
        // Noté avant l'envoi : si la réponse se perd, ses pièces ne serviront pas deux fois.
        self.sent.push(Sent {
            txid: txid.clone(),
            dest,
            amount: draft.amount,
            fee: draft.fee,
            change: returning,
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
                let log = self.save_log().err().map(|l| format!(" ; {l}"));
                Err(format!(
                    "rien n'a été envoyé : {e}{}",
                    log.unwrap_or_default()
                ))
            }
            Err(e) => Err(format!(
                "réponse du nœud perdue, l'envoi est peut-être parti : ne le refaites pas, suivez-le \
                 dans Transactions ({e})"
            )),
        }
    }

    fn resend(&mut self, txid: &str) -> Result<String, String> {
        let s = self.sent.iter().find(|s| s.txid == txid);
        let raw = &s.ok_or("envoi inconnu")?.raw;
        let tx = from_hex(raw).and_then(|b| Transaction::from_bytes(&b).ok());
        broadcast(&*self.rpc, &tx.ok_or("envoi illisible dans le journal")?).map_err(|e| {
            format!(
                "Le nœud n'a pas repris cet envoi. Il est peut-être déjà confirmé : attendez le \
                 prochain bloc avant d'en refaire un ({e})"
            )
        })?;
        Ok("Le nœud a bien cet envoi. Il sera confirmé dans un prochain bloc.".into())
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
        let count = copy.key_counts().1;
        self.backed_up = (count, copy.fingerprint(count));
        self.save_log()?;
        let advice = if disk(to) == disk(&self.config.wallet_path()) {
            ". Elle est sur le même disque que le portefeuille : copiez-la sur une clé USB."
        } else {
            ""
        };
        Ok(format!(
            "Sauvegarde faite et vérifiée : {}{advice}",
            to.display()
        ))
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
            "backed_up": self.backed_up.0, "backed_up_keys": self.backed_up.1, "sent": sent});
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
        // Un journal plus ancien n'a pas l'empreinte : la sauvegarde sera redemandée une fois.
        self.backed_up = (
            v["backed_up"].as_u64().unwrap_or(0) as usize,
            v["backed_up_keys"].as_str().unwrap_or("").into(),
        );
        let sent = v["sent"].as_array().and_then(|l| {
            l.iter()
                .map(|s| {
                    let inputs = s["inputs"].as_array()?.iter().map(|o| {
                        Some(OutPoint {
                            txid: monnaie::header::hex_to_internal(
                                o[0].as_str()
                                    .filter(|t| t.len() == 64 && from_hex(t).is_some())?,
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

/// Fait tourner `work`. S'il s'arrête sur une erreur imprévue, la fenêtre le dit au lieu de garder
/// d'anciens montants.
pub fn supervise(view: &Mutex<View>, work: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        view.clear_poison();
        let mut v = view.lock().unwrap();
        v.busy = false;
        v.draft = None;
        v.words = None;
        v.wallet = WalletState::Error(
            "Le portefeuille s'est arrêté sur une erreur imprévue. Fermez cette fenêtre et \
             rouvrez-la ; avant de refaire un envoi, regardez dans Transactions."
                .into(),
        );
    }
}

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
        let port = 21_000 + std::process::id() % 10_000 + PORT.fetch_add(1, Ordering::Relaxed);
        let addr = format!("127.0.0.1:{port}");
        let node = Arc::new(Mutex::new(monnaie::node::open_node(dir).unwrap()));
        let listener = std::net::TcpListener::bind(&addr).unwrap();
        std::thread::spawn(move || monnaie::mining::serve_rpc(listener, node));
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
            own_node: OwnNode::Never,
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
        assert!(s.notice.unwrap().1.contains("autre programme") && s.sent.is_empty() && s.unsent);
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

    /// Nœud qui reçoit l'envoi, mais dont la première réponse se perd.
    struct Deaf(RpcClient, std::cell::Cell<bool>);

    impl NodeRpc for Deaf {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            let answer = self.0.call(method, params);
            if method == "sendrawtransaction" && !self.1.replace(true) {
                return Err("délai dépassé".into());
            }
            answer
        }
    }

    #[test]
    fn send_again_after_a_lost_answer_then_a_reorg() {
        let dir = temp_dir("renvoi");
        let addr = node(&dir.join("noeud"));
        let elsewhere = monnaie::address::p2wpkh_address(&ELSEWHERE);
        let (mut e, v) = engine(&dir, &addr);
        step(&mut e, &v, Command::CreateWallet);
        let mine = step(&mut e, &v, Command::NewAddress(pass(""))).addresses[0].clone();
        for (n, to) in [(1, &mine), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        e.rpc = Box::new(Deaf(client(&addr), false.into()));
        step(&mut e, &v, pay(&elsewhere, COIN));
        let s = step(&mut e, &v, Command::Confirm(pass("")));
        assert!(!s.notice.unwrap().0 && !s.unsent);
        let s = step(&mut e, &v, Command::Resend(s.sent[0].txid.clone()));
        assert!(s.notice.as_ref().unwrap().0, "{:?}", s.notice);

        let before = e.wallet.as_ref().unwrap().coins(&*e.rpc).unwrap();
        client(&addr)
            .call("generate", json!([1, elsewhere]))
            .unwrap();
        e.refresh();
        assert_eq!(e.sent[0].state, SendState::Confirmed);
        // Monnaie dépensée depuis : toujours confirmé. Pièces d'origine revenues : plus confirmé.
        e.update_sent(&[]);
        assert_eq!(e.sent[0].state, SendState::Confirmed);
        e.update_sent(&before);
        assert_eq!(e.sent[0].state, SendState::Waiting);
        e.update_sent(&[]);
        assert_eq!(e.sent[0].state, SendState::Likely);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn password_change_never_looks_failed_and_backups_are_recognised() {
        let dir = temp_dir("empreinte");
        let (mut e, v) = engine(&dir, "127.0.0.1:1");
        step(&mut e, &v, Command::CreateWallet);
        let first = dir.join("a.json");
        assert!(!step(&mut e, &v, Command::Backup(first.clone())).backup_needed);
        // Le journal ne peut plus être écrit.
        std::fs::remove_file(e.log_path()).unwrap();
        std::fs::create_dir(e.log_path()).unwrap();
        let set = Command::SetPassword {
            old: pass(""),
            new: pass("un bon mot de passe"),
        };
        let s = step(&mut e, &v, set);
        assert!(
            s.notice.as_ref().unwrap().0 && s.backup_needed,
            "{:?}",
            s.notice
        );
        let mut w = e.fresh_wallet().unwrap();
        w.unlock("un bon mot de passe").unwrap();
        std::fs::remove_dir(e.log_path()).unwrap();
        assert!(!step(&mut e, &v, Command::Backup(dir.join("b.json"))).backup_needed);

        // Mot de passe changé par la ligne de commande.
        let path = dir.join("wallet.json");
        w.set_password(&path, "encore un autre").unwrap();
        e.reload_wallet();
        assert!(v.lock().unwrap().backup_needed);
        assert!(!step(&mut e, &v, Command::Backup(dir.join("c.json"))).backup_needed);
        // Ancienne sauvegarde remise en place, puis portefeuille neuf, dans le même dossier.
        std::fs::copy(&first, &path).unwrap();
        e.reload_wallet();
        assert!(v.lock().unwrap().backup_needed);
        assert!(!step(&mut e, &v, Command::Backup(dir.join("d.json"))).backup_needed);
        std::fs::remove_file(&path).unwrap();
        let (mut e, v) = engine(&dir, "127.0.0.1:1");
        assert!(step(&mut e, &v, Command::CreateWallet).backup_needed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn automatic_copy_counts_only_when_it_is_this_wallet() {
        let dir = temp_dir("copie-auto");
        let (mut e, v) = engine(&dir, "127.0.0.1:1");
        assert!(step(&mut e, &v, Command::CreateWallet).backup_needed);
        let (path, mark) = (dir.join("wallet.json"), dir.join("copie-ailleurs"));
        let hash = || {
            let content = std::fs::read(&path).unwrap();
            internal_to_hex(&monnaie::header::sha256d(&content))
        };
        let put = |text: String, at: u64| {
            std::fs::write(&mark, text).unwrap();
            let time = UNIX_EPOCH + Duration::from_secs(at);
            let f = std::fs::File::options().write(true).open(&mark).unwrap();
            f.set_modified(time).unwrap();
        };
        put("00".repeat(32), 1_000);
        e.refresh();
        assert!(v.lock().unwrap().backup_needed);
        put(format!("{}\n", hash()), 2_000);
        e.refresh();
        let s = v.lock().unwrap().clone();
        assert_eq!((s.backup_needed, s.auto_copy), (false, Some(2_000)));
        // Retenu après une fermeture ; périmé dès que les clés changent.
        let old = hash();
        let new = pass("un bon mot de passe");
        let set = Command::SetPassword { old: pass(""), new };
        assert!(step(&mut e, &v, set).backup_needed);
        put(old, 3_000);
        e.refresh();
        assert!(v.lock().unwrap().backup_needed, "copie de l'ancien fichier");
        put(hash(), 4_000);
        e.refresh();
        let (_, v) = engine(&dir, "127.0.0.1:1");
        assert!(!v.lock().unwrap().backup_needed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unexpected_stop_is_shown() {
        let v = Mutex::new(View {
            busy: true,
            ..Default::default()
        });
        supervise(&v, || {
            let _held = v.lock().unwrap();
            panic!("essai");
        });
        let v = v.lock().unwrap();
        assert!(!v.busy && matches!(v.wallet, WalletState::Error(_)));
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

    fn right_answers(v: &View) -> [Secret; 3] {
        let w = v.words.clone().unwrap();
        w.quiz
            .unwrap()
            .map(|n| pass(w.text.split(' ').nth(n).unwrap()))
    }

    #[test]
    fn old_addresses_keep_the_backup_warning_and_can_be_moved() {
        let dir = temp_dir("moteur-mots");
        let addr = node(&dir.join("noeud"));
        let (mut e, v) = engine(&dir, &addr);
        step(&mut e, &v, Command::CreateWallet);
        let new = pass("mot de passe 1");
        step(&mut e, &v, Command::SetPassword { old: pass(""), new });
        let old = step(&mut e, &v, Command::NewAddress(pass(""))).addresses[0].clone();
        let s = step(&mut e, &v, Command::ShowWords(pass("faux")));
        assert!(s.words.is_none() && !s.words_error.is_empty());

        // Abandonnés après avoir été montrés : c'est dit.
        step(&mut e, &v, Command::ShowWords(pass("mot de passe 1")));
        let s = step(&mut e, &v, Command::HideWords);
        assert!(matches!(&s.notice, Some((false, t)) if t.contains("jetez la feuille")));

        // Enregistrement impossible : les mots restent, et le nouvel essai réussit.
        let s = step(&mut e, &v, Command::ShowWords(pass("mot de passe 1")));
        let shown = s.words.clone().unwrap().text;
        let (path, aside) = (dir.join("wallet.json"), dir.join("ailleurs"));
        std::fs::rename(&path, &aside).unwrap();
        let s = step(&mut e, &v, Command::SaveWords(right_answers(&s)));
        assert!(s.words.as_ref().unwrap().error.contains("PAS enregistrés"));
        std::fs::rename(&aside, &path).unwrap();
        let s = step(&mut e, &v, Command::SaveWords(right_answers(&s)));
        assert!(s.has_words && s.words.is_none());

        // Ancienne adresse vide : elle peut encore être payée.
        assert!(!s.words_cover_all && s.backup_needed);
        assert_eq!((s.addresses.len(), s.covered_addresses), (2, 1));
        let new = s.addresses[0].clone();
        let elsewhere = monnaie::address::p2wpkh_address(&[7; 20]);
        for (n, to) in [(1, &old), (1, &new), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        let s = step(&mut e, &v, Command::Cancel);
        assert_eq!((s.uncovered, s.movable), (Some(50 * COIN), 50 * COIN));
        let s = step(&mut e, &v, Command::MoveCoins);
        assert!(s.draft.is_some(), "{:?}", s.notice);
        let s = step(&mut e, &v, Command::Confirm(pass("mot de passe 1")));
        assert_eq!((s.sent.len(), s.movable), (1, 0), "{:?}", s.notice);
        // Le total affiché ne perd que les frais, avant même le prochain bloc.
        let s = step(&mut e, &v, Command::Cancel);
        assert_eq!(s.available + s.returning, 100 * COIN - s.sent[0].fee);
        client(&addr)
            .call("generate", json!([1, elsewhere]))
            .unwrap();
        let s = step(&mut e, &v, Command::Cancel);
        assert_eq!(s.uncovered, Some(0));
        assert_eq!(s.sent[0].state, SendState::Confirmed);

        // Les mots seuls retrouvent tout ; un arrêt imprévu les efface de l'écran.
        let dir2 = temp_dir("moteur-mots-2");
        let (mut e2, v2) = engine(&dir2, &addr);
        let (words, password) = (pass(&shown), pass("autre secret"));
        let r = step(&mut e2, &v2, Command::Restore { words, password });
        assert_eq!(r.available, s.available, "{:?}", r.notice);
        step(&mut e2, &v2, Command::ShowWords(pass("autre secret")));
        assert!(v2.lock().unwrap().words.is_some());
        supervise(&v2, || panic!("essai"));
        assert!(v2.lock().unwrap().words.is_none());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn empty_node_restores_nothing() {
        let dir = temp_dir("moteur-vide");
        let addr = node(&dir.join("noeud"));
        let (mut e, v) = engine(&dir, &addr);
        let words = pass(&format!("{}art", "abandon ".repeat(23)));
        let password = pass("autre secret");
        let s = step(&mut e, &v, Command::Restore { words, password });
        assert_eq!(s.wallet, WalletState::Missing);
        assert!(matches!(&s.notice, Some((false, _))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
