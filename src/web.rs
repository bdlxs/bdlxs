//! Page publique de la pool, explorateur de blocs et portefeuille en ligne (`monnaie web`). Programme
//! à part, sans accès au portefeuille de cette machine : il ne connaît que quelques questions, posées
//! au RPC du nœud. Le portefeuille en ligne vit dans le navigateur du visiteur ; ce programme lui donne
//! les pièces d'adresses et transmet ses envois déjà signés, sans jamais voir de clé.

use crate::rpc_client::{RpcClient, RpcConfig};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Connexions traitées à la fois au plus.
const MAX_CONNECTIONS: usize = 64;
/// Taille au plus d'une demande.
const MAX_REQUEST: usize = 8 * 1024;
/// Temps au plus pour recevoir une demande entière, puis pour envoyer la réponse.
const DEADLINE: Duration = Duration::from_secs(5);
/// Une réponse sert de nouveau pendant ce temps : le nœud n'est pas dérangé à chaque visite.
const FRESH: Duration = Duration::from_secs(5);
const MAX_CACHED: usize = 500;
/// Questions posées au nœud par seconde au plus, hors page d'accueil : en tout, et par visiteur.
const MAX_ASKED: u32 = 20;
const MAX_ASKED_EACH: u32 = 4;
/// Demande du portefeuille en ligne (un envoi de 1 470 pièces tient dedans).
const MAX_BODY: usize = 512 * 1024;
/// Ses questions, à part : chacune parcourt toutes les pièces.
const MAX_WALLET_ASKED: u32 = 10;
const MAX_WALLET_ASKED_EACH: u32 = 3;
/// Demandes en cours à la fois : si le nœud est lent, le reste du site garde ses connexions.
const MAX_WALLET_WAITING: usize = 8;
/// Blocs par page.
const PAGE: u32 = 20;

const HTML: &str = include_str!("../site/pool.html");
const PAPER: &str = include_str!("../site/whitepaper.html");
const WALLET: &str = include_str!("../site/wallet.html");
const WALLET_SCRIPT: &str = include_str!("../site/wallet.js");
/// Fabriqué depuis `web-wallet` par `site/outils/portefeuille.sh`.
const WALLET_CODE: &[u8] = include_bytes!("../site/wallet.wasm");
const NEWS: &str = include_str!("../site/announcement.html");
const COIN: &str = include_str!("../site/coin.html");
const LEGAL: &str = include_str!("../site/legal.html");
/// Fabriqué depuis `whitepaper.html` par `site/outils/pdf.sh`.
const PDF: &[u8] = include_bytes!("../site/whitepaper.pdf");
const STYLE: &str = include_str!("../site/style.css");
const UI: &str = include_str!("../site/ui.js");
const COIN_SCRIPT: &str = include_str!("../site/coin.js");
const SCRIPT: &str = include_str!("../site/pool.js");
const ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "/gabarito.woff2",
        "font/woff2",
        include_bytes!("../site/gabarito.woff2"),
    ),
    (
        "/onest.woff2",
        "font/woff2",
        include_bytes!("../site/onest.woff2"),
    ),
    (
        "/marque.svg",
        "image/svg+xml",
        include_bytes!("../site/marque.svg"),
    ),
    (
        "/dm-sans.woff2",
        "font/woff2",
        include_bytes!("../site/dm-sans.woff2"),
    ),
    (
        "/inter.woff2",
        "font/woff2",
        include_bytes!("../site/inter.woff2"),
    ),
    (
        "/poppins.woff2",
        "font/woff2",
        include_bytes!("../site/poppins.woff2"),
    ),
    (
        "/roboto-mono.woff2",
        "font/woff2",
        include_bytes!("../site/roboto-mono.woff2"),
    ),
    (
        "/piece.webp",
        "image/webp",
        include_bytes!("../site/piece.webp"),
    ),
    ("/logo.png", "image/png", include_bytes!("../site/logo.png")),
    (
        "/cable.png",
        "image/png",
        include_bytes!("../site/cable.png"),
    ),
    (
        "/bdlxs.png",
        "image/png",
        include_bytes!("../site/bdlxs.png"),
    ),
    (
        "/coinminerstats.png",
        "image/png",
        include_bytes!("../site/coinminerstats.png"),
    ),
    (
        "/coinminerstats.svg",
        "image/svg+xml",
        include_bytes!("../site/coinminerstats.svg"),
    ),
    (
        "/miningboard.svg",
        "image/svg+xml",
        include_bytes!("../site/miningboard.svg"),
    ),
    (
        "/icone-arrow-right.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-arrow-right.svg"),
    ),
    (
        "/icone-arrow-up-right.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-arrow-up-right.svg"),
    ),
    (
        "/icone-check.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-check.svg"),
    ),
    (
        "/icone-chevron-left.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-chevron-left.svg"),
    ),
    (
        "/icone-copy.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-copy.svg"),
    ),
    (
        "/icone-menu-2.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-menu-2.svg"),
    ),
    (
        "/icone-search.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-search.svg"),
    ),
    (
        "/icone-x.svg",
        "image/svg+xml",
        include_bytes!("../site/icone-x.svg"),
    ),
];

/// Une page, où le style et les scripts portent l'empreinte de leur contenu : un navigateur (ou
/// Cloudflare) qui garde un ancien fichier ne le mélange pas avec une page neuve.
static PAGE_HTML: LazyLock<String> = LazyLock::new(|| stamped(HTML));
static PAPER_HTML: LazyLock<String> = LazyLock::new(|| stamped(PAPER));
static WALLET_HTML: LazyLock<String> = LazyLock::new(|| stamped(WALLET));
static LEGAL_HTML: LazyLock<String> = LazyLock::new(|| stamped(LEGAL));
static COIN_HTML: LazyLock<String> = LazyLock::new(|| stamped(COIN));
static NEWS_HTML: LazyLock<String> = LazyLock::new(|| stamped(NEWS));

/// Chaque page a aussi son adresse sous `/bdlxs`.
fn page(path: &str) -> Option<&'static str> {
    match path.strip_prefix("/bdlxs").unwrap_or(path) {
        "" | "/" => Some(PAGE_HTML.as_str()),
        "/whitepaper" => Some(PAPER_HTML.as_str()),
        "/wallet" => Some(WALLET_HTML.as_str()),
        "/coin" => Some(COIN_HTML.as_str()),
        "/legal" => Some(LEGAL_HTML.as_str()),
        "/announcement" => Some(NEWS_HTML.as_str()),
        _ => None,
    }
}

/// Le style, où les images et les polices portent aussi leur empreinte.
static STYLE_CSS: LazyLock<String> = LazyLock::new(|| stamped_assets(STYLE));

fn stamped(html: &str) -> String {
    let files: [(&str, &[u8]); 6] = [
        ("/coin.js", COIN_SCRIPT.as_bytes()),
        ("/style.css", STYLE_CSS.as_bytes()),
        ("/ui.js", UI.as_bytes()),
        ("/pool.js", SCRIPT.as_bytes()),
        ("/wallet.js", WALLET_SCRIPT.as_bytes()),
        ("/wallet.wasm", WALLET_CODE),
    ];
    files
        .iter()
        .fold(stamped_assets(html), |page, (name, content)| {
            stamp(&page, name, content)
        })
}

fn stamped_assets(text: &str) -> String {
    ASSETS
        .iter()
        .fold(text.to_string(), |text, (name, _, content)| {
            stamp(&text, name, content)
        })
}

fn stamp(text: &str, name: &str, content: &[u8]) -> String {
    let hash = crate::header::internal_to_hex(&crate::header::sha256d(content));
    text.replace(
        &format!("\"{name}\""),
        &format!("\"{name}?v={}\"", &hash[..12]),
    )
}

#[derive(Clone)]
struct Reply {
    status: &'static str,
    kind: &'static str,
    body: Arc<Vec<u8>>,
}

fn reply(status: &'static str, kind: &'static str, body: impl Into<Vec<u8>>) -> Reply {
    Reply {
        status,
        kind,
        body: Arc::new(body.into()),
    }
}

fn answer(result: Result<Value, String>, missing: &'static str) -> Reply {
    match result {
        Ok(v) => reply("200 OK", "application/json", v.to_string()),
        Err(_) => reply(
            "404 Not Found",
            "application/json",
            json!({ "error": crate::lang::tr(missing) }).to_string(),
        ),
    }
}

/// Blocs valables battus par un autre, tant que le nœud s'en souvient (jusqu'à son redémarrage).
/// Une branche aussi haute que la chaîne peut encore gagner : elle n'y est pas.
fn orphans(chains: &Value, height: &Value) -> Vec<Value> {
    let tips = chains["chains"].as_array().into_iter().flatten();
    tips.filter(|t| t["active"] == false && t["height"].as_u64() < height.as_u64())
        .map(|t| json!({ "hash": t["hash"], "height": t["height"] }))
        .collect()
}

struct Site {
    rpc: RpcClient,
    /// Adresse et port à donner aux mineurs.
    stratum: Option<String>,
    cache: Mutex<HashMap<Question, (Instant, Reply)>>,
    /// Une seule question à la fois au nœud ; début de la seconde en cours, et questions
    /// posées depuis par chaque visiteur.
    asking: Mutex<(Instant, HashMap<IpAddr, u32>)>,
    /// La même chose pour le portefeuille en ligne.
    wallets: Mutex<(Instant, HashMap<IpAddr, u32>)>,
    wallets_waiting: AtomicUsize,
    wallet_turn: Mutex<()>,
}

/// Une demande du portefeuille en ligne en cours ; rend sa place en partant.
struct Place<'a>(&'a AtomicUsize);

impl Place<'_> {
    fn take(count: &AtomicUsize) -> Option<Place<'_>> {
        let place = Place(count);
        // Rendue aussitôt (`Drop`) s'il y en avait déjà trop.
        (count.fetch_add(1, Ordering::SeqCst) < MAX_WALLET_WAITING).then_some(place)
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Compte une question de `visitor` ; faux s'il y en a trop dans la seconde.
fn allowed(
    asked: &mut (Instant, HashMap<IpAddr, u32>),
    visitor: IpAddr,
    each: u32,
    all: u32,
) -> bool {
    if asked.0.elapsed() >= Duration::from_secs(1) {
        *asked = (Instant::now(), HashMap::new());
    }
    let mine = asked.1.get(&visitor).copied().unwrap_or(0);
    // La seconde moitié est pour ceux qui n'ont encore rien demandé.
    let room = if mine == 0 { all } else { all / 2 };
    if mine >= each || asked.1.values().sum::<u32>() >= room {
        return false;
    }
    asked.1.insert(visitor, mine + 1);
    true
}

fn busy() -> Reply {
    let why = json!({ "error": crate::lang::tr("trop de demandes, réessayez") }).to_string();
    reply("503 Service Unavailable", "application/json", why)
}

/// Les seules questions du portefeuille en ligne, refaites ici plutôt que transmises telles quelles.
fn wallet_question(body: &[u8]) -> Option<(&'static str, Value)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    let params = v["params"].as_array()?;
    let plain = ["getblockchaininfo", "getconnectioncount", "getmempoolinfo"];
    if let Some(m) = plain.into_iter().find(|m| v["method"] == *m) {
        return params.is_empty().then(|| (m, json!([])));
    }
    match (v["method"].as_str()?, &params[..]) {
        ("listunspent", [scripts]) => {
            let scripts = scripts.as_array()?;
            let fits = (1..=crate::mining::MAX_LISTUNSPENT_SCRIPTS).contains(&scripts.len());
            // Adresses `bxl1q…` ordinaires seulement.
            let ok = |s: &Value| {
                s.as_str()
                    .is_some_and(|s| s.len() == 44 && s.starts_with("0014") && hex(s))
            };
            (fits && scripts.iter().all(ok)).then(|| ("listunspent", json!([scripts])))
        }
        ("sendrawtransaction", [Value::String(tx)]) if hex(tx) => {
            // `visitor` : le nœud la transmet, sans prendre une place des envois de son propriétaire.
            Some(("sendrawtransaction", json!([tx, "visitor"])))
        }
        _ => None,
    }
}

impl Site {
    fn new(rpc_addr: String, stratum: Option<String>) -> Self {
        Self {
            rpc: RpcClient::new(RpcConfig {
                addr: rpc_addr,
                user: String::new(),
                pass: String::new(),
            }),
            stratum,
            cache: Mutex::new(HashMap::new()),
            asking: Mutex::new((Instant::now(), HashMap::new())),
            wallets: Mutex::new((Instant::now(), HashMap::new())),
            wallets_waiting: AtomicUsize::new(0),
            wallet_turn: Mutex::new(()),
        }
    }

    fn get(&self, path: &str, visitor: IpAddr) -> Reply {
        if let Some(html) = page(path) {
            return reply("200 OK", "text/html; charset=utf-8", html);
        }
        match path {
            "/whitepaper.pdf" | "/bdlxs/whitepaper.pdf" => {
                return reply("200 OK", "application/pdf", PDF)
            }
            "/style.css" => return reply("200 OK", "text/css; charset=utf-8", STYLE_CSS.as_str()),
            "/ui.js" => return reply("200 OK", "text/javascript; charset=utf-8", UI),
            "/pool.js" => return reply("200 OK", "text/javascript; charset=utf-8", SCRIPT),
            "/coin.js" => return reply("200 OK", "text/javascript; charset=utf-8", COIN_SCRIPT),
            "/wallet.js" => {
                return reply("200 OK", "text/javascript; charset=utf-8", WALLET_SCRIPT)
            }
            "/wallet.wasm" => return reply("200 OK", "application/wasm", WALLET_CODE),
            _ => {}
        }
        if let Some((_, kind, content)) = ASSETS.iter().find(|(name, _, _)| *name == path) {
            return reply("200 OK", kind, *content);
        }
        let Some(question) = Question::parse(path) else {
            return reply("404 Not Found", "text/plain; charset=utf-8", "not found");
        };
        if let Some(r) = self.cached(&question) {
            return r;
        }
        let mut asked = self.asking.lock().unwrap();
        // Un autre visiteur a pu poser la même question entre-temps.
        if let Some(r) = self.cached(&question) {
            return r;
        }
        // L'accueil passe toujours : ses deux réponses servent à tous pendant `FRESH`.
        if !matches!(
            question,
            Question::Status | Question::MiningBoard | Question::Supply(_) | Question::Blocks(None)
        ) && !allowed(&mut asked, visitor, MAX_ASKED_EACH, MAX_ASKED)
        {
            return busy();
        }
        let r = self.ask(&question);
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|_, (at, _)| at.elapsed() < FRESH);
        if cache.len() >= MAX_CACHED {
            let oldest = cache.iter().min_by_key(|(_, (at, _))| *at);
            if let Some(q) = oldest.map(|(q, _)| q.clone()) {
                cache.remove(&q);
            }
        }
        cache.insert(question, (Instant::now(), r.clone()));
        r
    }

    /// Question du portefeuille en ligne. La réponse du nœud passe telle quelle, refus compris.
    fn wallet(&self, body: &[u8], visitor: IpAddr) -> Reply {
        let Some((method, params)) = wallet_question(body) else {
            return reply("400 Bad Request", "text/plain", "bad request");
        };
        // Compté avant d'attendre le nœud : s'il est lent, les demandes en trop partent aussitôt.
        let each = MAX_WALLET_ASKED_EACH;
        if !allowed(
            &mut self.wallets.lock().unwrap(),
            visitor,
            each,
            MAX_WALLET_ASKED,
        ) {
            return busy();
        }
        let Some(_place) = Place::take(&self.wallets_waiting) else {
            return busy();
        };
        // Une seule à la fois devant le nœud.
        let turn = self.wallet_turn.lock().unwrap();
        let answer = self.rpc.call(method, params);
        drop(turn);
        match answer {
            Ok(v) => reply(
                "200 OK",
                "application/json",
                json!({ "result": v }).to_string(),
            ),
            // Le nœud a répondu non, par opposition à un nœud injoignable.
            Err(e) if e.starts_with(&format!("RPC {method} error")) => reply(
                "200 OK",
                "application/json",
                json!({ "error": e }).to_string(),
            ),
            Err(_) => reply(
                "502 Bad Gateway",
                "application/json",
                json!({ "error": crate::lang::tr("nœud indisponible") }).to_string(),
            ),
        }
    }

    fn cached(&self, question: &Question) -> Option<Reply> {
        let cache = self.cache.lock().unwrap();
        let (at, r) = cache.get(question)?;
        (at.elapsed() < FRESH).then(|| r.clone())
    }

    /// Ne donne que ce qui est connu : la pool ne compte pas ses blocs sur 24 h, donc pas ce champ.
    fn miningboard(&self) -> Result<Value, String> {
        let network = self.rpc.call("getnetworkstats", json!([]))?;
        let pool = self.rpc.call("getpoolstats", json!([]))?;
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
        let coins = |v: &Value| v.as_i64().unwrap_or(0) as f64 / crate::params::COIN as f64;
        let mut out = json!({
            "spec": "miningboard-pool-v1", "coin": "BXL", "algorithm": "SHA-256d",
            "updated_at": iso(now),
            "pool": { "hashrate": pool["hashrate"], "miners": pool["miners"],
                "workers": pool["workers"], "fee_percent": pool["fee_percent"].as_u64().unwrap_or(0), "payout_scheme": "SOLO" },
            "network": { "hashrate": network["hashrate"], "difficulty": network["difficulty"],
                "height": network["height"], "block_reward": coins(&network["reward"]),
                "block_time": network["block_time"] },
        });
        // Un bloc devenu orphelin n'est plus connu : pas de date plutôt qu'une fausse.
        if let Some(last) = pool["blocks"][0]["hash"].as_str() {
            let block = self.rpc.call("getblock", json!([last]));
            if let Some(time) = block.ok().and_then(|b| b["time"].as_u64()) {
                out["pool"]["last_block_at"] = iso(time).into();
            }
        }
        if let Some(to) = &self.stratum {
            out["stratum"] =
                json!([{ "url": format!("stratum+tcp://{to}"), "region": "eu", "tls": false }]);
        }
        Ok(out)
    }

    fn ask(&self, question: &Question) -> Reply {
        match question {
            Question::Status => {
                let all = self
                    .rpc
                    .call("getnetworkstats", json!([]))
                    .and_then(|net| Ok((net, self.rpc.call("getpoolstats", json!([]))?)));
                match all {
                    Ok((network, pool)) => {
                        let chains = self.rpc.call("getchains", json!([20])).unwrap_or_default();
                        let orphans = orphans(&chains, &network["height"]);
                        answer(
                            Ok(
                                json!({ "coin": "BXL", "algorithm": "SHA-256d", "network": network,
                                "pool": pool, "stratum": self.stratum, "mode": "solo",
                                "fee": pool["fee_percent"].as_u64().unwrap_or(0),
                                "mining_servers": mining_servers(),
                                "maturity": network["maturity"], "orphans": orphans }),
                            ),
                            "",
                        )
                    }
                    Err(_) => reply(
                        "503 Service Unavailable",
                        "application/json",
                        json!({ "error": crate::lang::tr("nœud indisponible") }).to_string(),
                    ),
                }
            }
            Question::MiningBoard => answer(self.miningboard(), "nœud indisponible"),
            Question::Supply(kind) => match self.rpc.call("getsupply", json!([])) {
                Ok(s) => reply("200 OK", "application/json", supply(&s, *kind).to_string()),
                // Jamais un ancien chiffre ni un chiffre calculé à la place du vrai.
                Err(_) => reply(
                    "503 Service Unavailable",
                    "application/json",
                    json!({ "error": crate::lang::tr("nœud indisponible") }).to_string(),
                ),
            },
            Question::Blocks(from) => answer(
                self.rpc.call("getblocks", json!([from, PAGE])),
                "blocs inconnus",
            ),
            Question::Tx(t) => answer(
                self.rpc.call("gettransaction", json!([t])),
                "transaction inconnue",
            ),
            Question::Block(b) => answer(self.rpc.call("getblock", json!([b])), "bloc inconnu"),
            Question::Miner(a) => answer(
                self.rpc.call("getpoolstats", json!([a])),
                "adresse invalide",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Question {
    Status,
    /// Les chiffres de la pool au format de MiningBoard (`miningboard-pool-v1`).
    MiningBoard,
    /// Pièces existantes : tout, ou un seul chiffre au format de CoinGecko (`{"result":"…"}`).
    Supply(Option<&'static str>),
    /// Page de blocs, à partir de cette hauteur en descendant.
    Blocks(Option<u32>),
    /// Hauteur ou empreinte.
    Block(String),
    Tx(String),
    Miner(String),
}

impl Question {
    fn parse(path: &str) -> Option<Question> {
        let path = path.strip_prefix("/api/v1/")?;
        let word = |s: &str, max: usize| {
            let ok = !s.is_empty() && s.len() <= max;
            (ok && s.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| s.to_string())
        };
        match path.split_once('/') {
            None if path == "status" => Some(Question::Status),
            None if path == "miningboard" => Some(Question::MiningBoard),
            Some(("miningboard", "BXL")) => Some(Question::MiningBoard),
            None if path == "blocks" => Some(Question::Blocks(None)),
            None if path == "supply" => Some(Question::Supply(None)),
            Some(("supply", kind)) => ["total", "circulating", "max"]
                .into_iter()
                .find(|k| *k == kind)
                .map(|k| Question::Supply(Some(k))),
            Some(("blocks", from)) => Some(Question::Blocks(Some(from.parse().ok()?))),
            // Une seule écriture par bloc : « 007 » ou des majuscules ne font pas une autre question.
            Some(("block", b)) if b.len() == 64 && b.bytes().all(|c| c.is_ascii_hexdigit()) => {
                Some(Question::Block(b.to_ascii_lowercase()))
            }
            Some(("tx", t)) if t.len() == 64 && t.bytes().all(|c| c.is_ascii_hexdigit()) => {
                Some(Question::Tx(t.to_ascii_lowercase()))
            }
            Some(("block", b)) => Some(Question::Block(b.parse::<u32>().ok()?.to_string())),
            Some(("miner", a)) => Some(Question::Miner(word(a, 90)?)),
            _ => None,
        }
    }
}

/// Montant en BXL, décimales comprises : du texte, pour ne rien arrondir.
fn decimal(atoms: i64) -> String {
    let coin = crate::params::COIN;
    format!("{}.{:08}", atoms / coin, atoms % coin)
}

/// Personne n'a de pièces bloquées par le protocole : tout ce qui existe circule, y compris les
/// pièces du créateur et les récompenses qui attendent encore d'être dépensables.
fn supply(s: &Value, kind: Option<&str>) -> Value {
    let amount = |name: &str| decimal(s[name].as_i64().unwrap_or(0));
    match kind {
        Some("max") => json!({ "result": amount("max") }),
        Some(_) => json!({ "result": amount("total") }),
        None => json!({
            "coin": "BXL", "decimals": 8,
            "height": s["height"], "block_hash": s["hash"], "updated_at": iso(s["time"].as_u64().unwrap_or(0)),
            "total_supply": amount("total"), "circulating_supply": amount("total"),
            "max_supply": amount("max"), "scheduled_supply": amount("scheduled"),
            "utxos": s["utxos"],
        }),
    }
}

/// Secondes Unix en date ISO 8601 (jours en année, mois, jour : calcul de Howard Hinnant).
fn iso(time: u64) -> String {
    let (days, s) = (time / 86_400 + 719_468, time % 86_400);
    let (era, doe) = (days / 146_097, days % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (s / 3_600, s / 60 % 60, s % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Le visiteur : l'adresse donnée par le tunnel Cloudflare s'il est sur cette machine, sinon celle
/// de la connexion. Une box IPv6 a tout un /64 : elle compte pour une.
fn visitor(peer: IpAddr, request: &str) -> IpAddr {
    let named = request.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        let ok = k.eq_ignore_ascii_case("cf-connecting-ip");
        ok.then(|| v.trim().parse().ok()).flatten()
    });
    let peer = peer.to_canonical();
    let named = named.filter(|_| peer.is_loopback());
    match named.unwrap_or(peer).to_canonical() {
        IpAddr::V6(a) => Ipv6Addr::from_bits(a.to_bits() >> 64 << 64).into(),
        v4 => v4,
    }
}

struct Request {
    method: String,
    path: String,
    visitor: IpAddr,
    /// Vide sauf pour le portefeuille en ligne.
    body: Vec<u8>,
}

const WALLET_API: &str = "/api/v1/wallet";

fn read_request(s: &mut TcpStream) -> io::Result<Request> {
    let peer = s.peer_addr()?.ip();
    let end = Instant::now() + DEADLINE;
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    let mut more = |data: &mut Vec<u8>, max: usize| {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || data.len() > max {
            return Err(io::ErrorKind::InvalidData.into());
        }
        s.set_read_timeout(Some(left))?;
        match s.read(&mut buf)? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                data.extend_from_slice(&buf[..n]);
                Ok::<(), io::Error>(())
            }
        }
    };
    let head = loop {
        // Seule la fin peut être nouvelle, mais une demande est courte : tout relire suffit.
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        more(&mut data, MAX_REQUEST)?;
    };
    let mut body = data.split_off(head);
    let text = String::from_utf8_lossy(&data);
    let mut words = text.lines().next().unwrap_or("").split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let path = target.split('?').next().unwrap_or("");
    if method == "POST" && path == WALLET_API {
        let header = |name: &str| {
            text.lines().skip(1).find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case(name).then(|| v.trim())
            })
        };
        let len = header("content-length").and_then(|v| v.parse::<usize>().ok());
        let len = len.filter(|n| *n <= MAX_BODY);
        // Exiger ce type empêche une page d'un autre site de poser la question.
        let json = header("content-type") == Some("application/json");
        let len = len.filter(|_| json).ok_or(io::ErrorKind::InvalidData)?;
        while body.len() < len {
            more(&mut body, MAX_BODY)?;
        }
        body.truncate(len);
    }
    Ok(Request {
        method: method.to_string(),
        path: path.to_string(),
        visitor: visitor(peer, &text),
        body,
    })
}

fn serve(site: &Site, s: &mut TcpStream) -> io::Result<()> {
    let Request {
        method,
        path,
        visitor,
        body,
    } = read_request(s)?;
    let wallet = path == WALLET_API;
    let r = match method.as_str() {
        "POST" if wallet => site.wallet(&body, visitor),
        "GET" | "HEAD" => site.get(&path, visitor),
        _ => reply("405 Method Not Allowed", "text/plain", "GET only"),
    };
    let api = path.starts_with("/api/");
    let keep = match (r.status, api) {
        _ if wallet => "no-store",
        ("200 OK", true) => "public, max-age=5",
        ("200 OK", false) if page(&path).is_some() => "no-cache",
        ("200 OK", false) => "public, max-age=300",
        _ => "no-store",
    };
    let mut out = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\
         Cache-Control: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Strict-Transport-Security: max-age=31536000\r\n\
         Content-Security-Policy: default-src 'none'; img-src 'self'; script-src 'self'{}; frame-src 'self'; \
         connect-src 'self'; style-src 'self'; font-src 'self'; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'\r\n{}\r\n",
        r.status,
        r.kind,
        r.body.len(),
        keep,
        // Le module du portefeuille en ligne, et rien d'autre.
        if page(&path) == Some(WALLET_HTML.as_str()) {
            " 'wasm-unsafe-eval'"
        } else {
            ""
        },
        // Données publiques : un autre site peut les lire.
        if api && !wallet {
            "Access-Control-Allow-Origin: *\r\n"
        } else {
            ""
        },
    )
    .into_bytes();
    if method != "HEAD" {
        out.extend_from_slice(&r.body);
    }
    let end = Instant::now() + DEADLINE;
    let mut rest = &out[..];
    while !rest.is_empty() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        s.set_write_timeout(Some(left))?;
        match s.write(rest)? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            n => rest = &rest[n..],
        }
    }
    Ok(())
}

/// Only publish Stratum endpoints explicitly enabled by the operator.
/// Node RPC addresses and credentials never enter the response.
fn mining_servers() -> Value {
    let mut servers = json!({});
    let coins = ["BXL", "BTC", "BTC_NMC", "BCH", "XEC", "DGB", "PPC", "LCC"];
    let symbols = coins
        .iter()
        .flat_map(|coin| ["", "_PPLNS", "_PROP"].map(|mode| format!("{coin}{mode}")))
        .chain(["BXL_RANDOMX".into()])
        .filter(|symbol| symbol != "BXL"); // Le solo BXL est la pool de ce programme
    for symbol in symbols {
        let Ok(endpoint) = std::env::var(format!("BDL_{symbol}_STRATUM")) else {
            continue;
        };
        let Some((host, port)) = endpoint.split_once(':') else {
            continue;
        };
        if !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            && port.parse::<u16>().is_ok_and(|n| n > 0)
        {
            servers[symbol] = json!({ "stratum": endpoint, "fee": 2 });
        }
    }
    servers
}

/// Sert les pages sur `listener`, sans fin.
pub fn run(listener: TcpListener, rpc_addr: String, stratum: Option<String>) {
    let site = Arc::new(Site::new(rpc_addr, stratum));
    let open = Arc::new(AtomicUsize::new(0));
    for s in listener.incoming() {
        let Ok(mut s) = s else { continue };
        if open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue;
        }
        open.fetch_add(1, Ordering::SeqCst);
        let (site, here) = (Arc::clone(&site), Arc::clone(&open));
        let started = std::thread::Builder::new().spawn(move || {
            let _ = serve(&site, &mut s);
            let _ = s.shutdown(Shutdown::Both);
            here.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate::testutil::{g, grow, temp_dir};

    #[test]
    fn only_known_questions_reach_the_node() {
        let q = |p: &str| Question::parse(p);
        assert_eq!(q("/api/v1/status"), Some(Question::Status));
        assert_eq!(q("/api/v1/blocks/12"), Some(Question::Blocks(Some(12))));
        assert_eq!(q("/api/v1/supply"), Some(Question::Supply(None)));
        assert_eq!(q("/api/v1/supply/max"), Some(Question::Supply(Some("max"))));
        assert_eq!(q("/api/v1/block/7"), Some(Question::Block("7".into())));
        assert_eq!(q("/api/v1/block/007"), q("/api/v1/block/7"));
        let hash = "AB".repeat(32);
        let same = q(&format!("/api/v1/block/{}", hash.to_lowercase()));
        assert_eq!(q(&format!("/api/v1/block/{hash}")), same);
        for bad in [
            "/api/v1/generate",
            "/api/v1/block/",
            "/api/v1/block/abc",
            "/api/v1/block/../x",
            "/api/v1/miner/a%20b",
            "/api/v1/blocks/-1",
            "/wallet.json",
            "/api/v1/status/x",
            "/api/v1/supply/",
            "/api/v1/supply/autre",
        ] {
            assert_eq!(q(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_online_wallet_asks_only_its_own_questions() {
        let ok = |v: Value| wallet_question(v.to_string().as_bytes()).is_some();
        let script = format!("0014{}", "ab".repeat(20));
        let list = |n: usize| vec![script.clone(); n];
        assert!(ok(json!({ "method": "getmempoolinfo", "params": [] })));
        assert!(ok(
            json!({ "method": "listunspent", "params": [list(100)] })
        ));
        assert!(ok(
            json!({ "method": "sendrawtransaction", "params": ["02ab"] })
        ));
        for bad in [
            json!({ "method": "listunspent", "params": [list(101)] }),
            json!({ "method": "listunspent", "params": [[]] }),
            json!({ "method": "listunspent", "params": [["51"]] }),
            json!({ "method": "listunspent", "params": [list(1), 1] }),
            json!({ "method": "sendrawtransaction", "params": ["zz"] }),
            json!({ "method": "sendrawtransaction", "params": [""] }),
            json!({ "method": "getmempoolinfo", "params": [1] }),
            json!({ "method": "getblocktemplate", "params": [] }),
            json!({ "method": "choosechain", "params": ["00"] }),
            json!({ "method": "generate", "params": [1, "x"] }),
            json!({ "params": [] }),
            json!([]),
        ] {
            assert!(!ok(bad.clone()), "{bad}");
        }
    }

    #[test]
    fn insistent_visitors_leave_room_for_others() {
        let mut asked = (Instant::now() + Duration::from_secs(60), HashMap::new());
        let mut ask = |n: u8| allowed(&mut asked, IpAddr::from([10, 0, 0, n]), 3, 10);
        let pushy = (0..20).filter(|i| ask(1 + i % 2)).count();
        assert_eq!(pushy, 5);
        let others = (3..20).filter(|n| ask(*n)).count();
        assert_eq!(others, 5);
    }

    #[test]
    fn waiting_places_are_counted_and_given_back() {
        let count = AtomicUsize::new(0);
        let all: Vec<_> = (0..MAX_WALLET_WAITING)
            .map(|_| Place::take(&count).unwrap())
            .collect();
        assert!(Place::take(&count).is_none());
        drop(all);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(Place::take(&count).is_some());
    }

    #[test]
    fn dates_are_written_in_iso() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso(1_797_938_362), "2026-12-22T11:19:22Z");
        assert_eq!(iso(1_798_761_599), "2026-12-31T23:59:59Z");
    }

    fn fetch(to: std::net::SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(to).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn visitors_are_told_apart_only_by_the_local_tunnel() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let req = |a: &str| format!("GET / HTTP/1.1\r\nCF-Connecting-IP: {a}\r\n\r\n");
        let home = ip("127.0.0.1");
        assert_eq!(visitor(home, &req("203.0.113.9")), ip("203.0.113.9"));
        assert_eq!(
            visitor(home, &req("2001:db8::1")),
            visitor(home, &req("2001:db8::2"))
        );
        assert_eq!(visitor(home, &req("n'importe")), home);
        // IPv4 écrite en IPv6 : la même adresse, et pas une même place pour tout l'IPv4.
        assert_eq!(
            visitor(ip("::ffff:127.0.0.1"), &req("::ffff:203.0.113.9")),
            ip("203.0.113.9")
        );
        // Venu directement du réseau : il ne choisit pas son nom.
        assert_eq!(
            visitor(ip("192.168.1.9"), &req("203.0.113.9")),
            ip("192.168.1.9")
        );
    }

    #[test]
    fn pages_load_their_static_files() {
        let site = Site::new("127.0.0.1:1".into(), None);
        let get = |path| site.get(path, "127.0.0.1".parse().unwrap());
        let asked = [
            "/",
            "/whitepaper",
            "/announcement",
            "/legal",
            "/coin",
            "/wallet",
            "/style.css",
        ]
        .map(|path| {
            let r = get(path);
            assert_eq!(r.status, "200 OK", "{path}");
            String::from_utf8_lossy(&r.body).into_owned()
        })
        .join("\n");
        let ends = [".js", ".wasm", ".css", ".png", ".svg", ".woff2", ".webp"];
        let parts = asked.split(['"', '(', ')']);
        let parts: Vec<_> = parts
            .filter(|p| {
                p.starts_with('/')
                    && ends
                        .iter()
                        .any(|e| p.split('?').next().unwrap().ends_with(e))
            })
            .collect();
        for &(name, kind, _) in ASSETS {
            let r = get(name);
            assert_eq!(r.status, "200 OK", "{name}");
            assert_eq!(r.kind, kind, "{name}");
            // Anciennes ressources publiques, conservées même sans référence locale.
            if !matches!(
                name,
                "/dm-sans.woff2"
                    | "/inter.woff2"
                    | "/poppins.woff2"
                    | "/piece.webp"
                    | "/logo.png"
                    | "/cable.png"
                    | "/icone-arrow-right.svg"
                    | "/icone-arrow-up-right.svg"
                    | "/icone-chevron-left.svg"
            ) {
                assert!(
                    parts.iter().any(|p| p.split('?').next() == Some(name)),
                    "{name}"
                );
            }
        }
        for name in ["/wallet.js", "/wallet.wasm"] {
            assert!(parts.iter().any(|p| p.starts_with(name)), "{name}");
        }
        for p in parts {
            assert!(p.contains("?v="), "{p} pourrait rester ancien");
            let path = p.split('?').next().unwrap();
            assert_eq!(get(path).status, "200 OK", "{p}");
        }
    }

    #[test]
    fn pages_and_blocks_are_served() {
        let dir = temp_dir("web");
        let mut n = crate::node::open_node(&dir).unwrap();
        let hashes = grow(&mut n, g(), 30, 1);
        let node = Arc::new(Mutex::new(n));
        let rpc = TcpListener::bind("127.0.0.1:0").unwrap();
        let rpc_addr = rpc.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for s in rpc.incoming() {
                let _ = crate::mining::handle_rpc_conn(s.unwrap(), Arc::clone(&node));
            }
        });
        let web = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = web.local_addr().unwrap();
        std::thread::spawn(move || run(web, rpc_addr, Some("pool.example:1".into())));
        let get = |p: &str| fetch(to, &format!("GET {p} HTTP/1.1\r\nHost: x\r\n\r\n"));
        let body = |r: &str| -> Value {
            serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap()
        };

        assert!(get("/").contains("<!DOCTYPE html>"));
        assert!(get("/").contains("Cache-Control: no-cache\r\n"));
        assert!(get("/whitepaper").contains("Cache-Control: no-cache\r\n"));
        for p in [
            "",
            "/",
            "/whitepaper",
            "/announcement",
            "/legal",
            "/whitepaper.pdf",
        ] {
            let r = fetch(to, &format!("HEAD /bdlxs{p} HTTP/1.1\r\n\r\n"));
            assert!(r.starts_with("HTTP/1.1 200"), "/bdlxs{p}");
        }
        assert!(get("/bdlxs.png").contains("image/png"));
        // Le module du portefeuille ne tourne que sur sa page.
        assert!(get("/wallet").contains("script-src 'self' 'wasm-unsafe-eval';"));
        assert!(get("/").contains("script-src 'self';"));
        let post = |path: &str, kind: &str, body: &str| {
            let len = body.len();
            let head =
                format!("POST {path} HTTP/1.1\r\nContent-Type: {kind}\r\nContent-Length: {len}");
            fetch(to, &format!("{head}\r\n\r\n{body}"))
        };
        let json = "application/json";
        let info = r#"{"method":"getblockchaininfo","params":[]}"#;
        let r = post(WALLET_API, json, info);
        assert!(
            r.contains("no-store") && !r.contains("Access-Control"),
            "{r}"
        );
        assert_eq!(body(&r)["result"]["blocks"], 30);
        assert!(post(WALLET_API, "text/plain", info).is_empty());
        assert!(post(WALLET_API, json, "{}").starts_with("HTTP/1.1 400"));
        assert!(post("/api/v1/status", json, info).starts_with("HTTP/1.1 405"));
        assert!(get(WALLET_API).starts_with("HTTP/1.1 404"));
        let huge = format!("POST {WALLET_API} HTTP/1.1\r\nContent-Type: {json}\r\nContent-Length: 99999999\r\n\r\n");
        assert!(fetch(to, &huge).is_empty());
        std::thread::sleep(Duration::from_secs(1));
        let tx = r#"{"method":"sendrawtransaction","params":["00"]}"#;
        assert!(body(&post(WALLET_API, json, tx))["error"].is_string());
        let many: Vec<_> = (0..8).map(|_| post(WALLET_API, json, info)).collect();
        assert!(many.iter().any(|r| r.contains(" 503 ")));
        assert!(get("/bdlxs/rien").starts_with("HTTP/1.1 404"));
        let status = body(&get("/api/v1/status"));
        assert_eq!(status["network"]["height"], 30);
        assert_eq!(status["stratum"], "pool.example:1");
        assert_eq!(status["orphans"], json!([]));
        assert_eq!(status["maturity"], crate::params::COINBASE_MATURITY);
        let tip = |active: bool, h: u32| json!({ "active": active, "height": h, "hash": "ab" });
        let chains = json!({ "chains": [tip(true, 9), tip(false, 9), tip(false, 8)] });
        assert_eq!(
            orphans(&chains, &json!(9)),
            [json!({ "hash": "ab", "height": 8 })]
        );
        let board = body(&get("/api/v1/miningboard"));
        assert_eq!(board["coin"], "BXL");
        assert_eq!(body(&get("/api/v1/miningboard/BXL"))["coin"], "BXL");
        assert_eq!(board["pool"]["miners"], 0);
        assert_eq!(board["network"]["height"], 30);
        assert_eq!(board["network"]["block_reward"], 50.0);
        assert_eq!(board["stratum"][0]["url"], "stratum+tcp://pool.example:1");
        assert!(board["pool"].get("last_block_at").is_none());
        // Les pièces qui existent vraiment, comptées une à une dans le nœud.
        let supply = body(&get("/api/v1/supply"));
        assert_eq!(supply["height"], 30);
        assert_eq!(supply["utxos"], 30);
        assert_eq!(supply["scheduled_supply"], "1500.00000000");
        let max = decimal(crate::params::supply(u32::MAX));
        for (path, value) in [
            ("total", "1500.00000000"),
            ("circulating", "1500.00000000"),
            ("max", &max),
        ] {
            let r = get(&format!("/api/v1/supply/{path}"));
            assert!(r.starts_with("HTTP/1.1 200") && r.contains("application/json"));
            assert!(r.contains("Access-Control-Allow-Origin: *"));
            assert_eq!(body(&r), json!({ "result": value }), "{path}");
            assert_eq!(supply[format!("{path}_supply")], value);
        }
        assert!(get("/coin").contains("BDLGLUA"));
        let list = body(&get("/api/v1/blocks"));
        assert_eq!(list.as_array().unwrap().len(), PAGE as usize);
        assert_eq!(list[0]["height"], 30);
        assert_eq!(body(&get("/api/v1/blocks/3")).as_array().unwrap().len(), 4);
        let tip = crate::header::internal_to_hex(hashes.last().unwrap());
        let block = body(&get(&format!("/api/v1/block/{tip}")));
        assert_eq!(block["height"], 30);
        assert_eq!(block, body(&get("/api/v1/block/30")));
        assert!(get("/api/v1/block/31").starts_with("HTTP/1.1 404"));
        let txid = block["txs"][0]["txid"].as_str().unwrap();
        std::thread::sleep(Duration::from_secs(1)); // `MAX_ASKED_EACH`
        let tx = body(&get(&format!("/api/v1/tx/{}", txid.to_uppercase())));
        assert_eq!((&tx["txid"], &tx["height"]), (&json!(txid), &json!(30)));
        assert!(get(&format!("/api/v1/tx/{tip}")).starts_with("HTTP/1.1 404"));
        assert!(get("/api/v1/miner/pas-une").starts_with("HTTP/1.1 404"));
        // Des demandes toutes différentes : le nœud n'en voit que quelques-unes, l'accueil marche.
        let refused = (1_000..1_060)
            .filter(|h| get(&format!("/api/v1/block/{h}")).starts_with("HTTP/1.1 503"))
            .count();
        assert!(refused > 0);
        // Un visiteur gourmand n'empêche pas les autres de regarder.
        let ask = |who: &str, h: u32| {
            let r = format!("GET /api/v1/block/{h} HTTP/1.1\r\nCF-Connecting-IP: {who}\r\n\r\n");
            fetch(to, &r)
        };
        std::thread::sleep(Duration::from_millis(1_100));
        let greedy: Vec<_> = (2_000..2_008).map(|h| ask("203.0.113.9", h)).collect();
        assert!(greedy
            .iter()
            .any(|r| r.contains("no-store") && r.contains(" 503 ")));
        assert!(ask("198.51.100.4", 5).starts_with("HTTP/1.1 200"));
        assert!(get("/api/v1/status").starts_with("HTTP/1.1 200"));
        assert!(fetch(to, "POST / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 405"));
        let huge = format!("GET / HTTP/1.1\r\nX: {}", "a".repeat(2 * MAX_REQUEST));
        assert_eq!(fetch(to, &huge), "");
        std::fs::remove_dir_all(dir).ok();
    }
}
