//! Le nœud lancé avec la fenêtre, comme dans Bitcoin Core. Si un nœud tourne déjà sur cette
//! machine, la fenêtre s'en sert et n'en lance pas d'autre.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use monnaie::mining::LocalNode;
use monnaie::node::{self, NodeConfig};
use monnaie::params::{self, Network};

use monnaie::pool::{PoolConfig, DEFAULT_MIN_DIFFICULTY};

use crate::engine::{Config, PoolInfo, View};
use crate::settings::Settings;

/// Nœud public de départ, par deux chemins, avec leur adresse si un filtre DNS bloque le nom. Les
/// autres nœuds se découvrent ensuite, et sont retenus dans `peers.dat`.
const FIRST: [&str; 4] = [
    "pool.bdl-pool.com:53933",
    "193.161.193.99:53933",
    "node.bdl-pool.com:29650",
    "13.143.243.147:29650",
];

/// Fil de la fenêtre et fil du portefeuille : leurs pannes ne sont pas celles du nœud.
pub const WALLET_THREAD: &str = "portefeuille";

static NODE: OnceLock<Arc<Mutex<LocalNode>>> = OnceLock::new();

/// Port de minage : celui d'après le RPC, comme dans la documentation.
pub fn pool_port() -> u16 {
    params::chain().rpc_port + 1
}

/// Adresse de cet ordinateur chez lui. Rien n'est envoyé : le système dit seulement par où il
/// passerait.
fn lan_address() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then(|| ip.to_string())
}

/// Ouvre la pool solo aux mineurs de la maison ; le résultat va dans la vue.
pub fn start_pool(view: &Mutex<View>) {
    let result = NODE
        .get()
        .ok_or("le nœud n'est pas encore prêt".to_string())
        .and_then(|node| {
            let cfg = PoolConfig {
                listen_addr: format!("0.0.0.0:{}", pool_port()),
                relay_addr: None,
                payout_script: Vec::new(),
                fee_script: None,
                share_difficulty: 1024.0,
                min_difficulty: DEFAULT_MIN_DIFFICULTY,
                pool_tag: b"/BDLXS/".to_vec(),
            };
            node::start_pool(node, cfg)
        });
    let mut v = view.lock().unwrap();
    match result {
        Ok(()) => {
            let lan = lan_address();
            v.pool = Some(PoolInfo {
                lan,
                ..Default::default()
            });
            v.pool_error.clear();
        }
        Err(e) => v.pool_error = e,
    }
}

/// Un programme répond-il déjà à cette adresse ?
pub fn already_running(rpc_addr: &str) -> bool {
    let Ok(mut all) = rpc_addr.to_socket_addrs() else {
        return false;
    };
    all.any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok())
}

fn seeds() -> Vec<SocketAddr> {
    if params::chain().network != Network::Main {
        return Vec::new();
    }
    // Sans confiance particulière : ces adresses peuvent changer de mains.
    // Une seule par nom : un DNS détourné ne choisit pas les deux.
    let mut all: Vec<_> = FIRST
        .iter()
        .filter_map(|p| p.to_socket_addrs().ok()?.next())
        .collect();
    all.dedup();
    all
}

/// Lance le nœud dans son propre fil. `View::own_node` dit où il en est.
pub fn start(config: &Config, view: &Arc<Mutex<View>>) -> Result<(), String> {
    view.lock().unwrap().own_node = Some(String::new());
    let stopped = {
        let view = Arc::clone(view);
        move |why: String| {
            eprintln!("nœud : {why}");
            let mut v = view.lock().unwrap_or_else(|e| e.into_inner());
            v.own_node = Some(why);
        }
    };
    // Le nœud a plusieurs fils : si l'un tombe, le dire au lieu de laisser croire que tout va.
    let (old, tell) = (std::panic::take_hook(), stopped.clone());
    std::panic::set_hook(Box::new(move |info| {
        old(info);
        let here = std::thread::current();
        if !matches!(here.name(), Some("main" | WALLET_THREAD)) {
            tell(
                "le nœud s'est arrêté à cause d'une erreur : fermez puis rouvrez le portefeuille"
                    .into(),
            );
        }
    }));
    let cfg = NodeConfig {
        data_dir: config.datadir.clone(),
        peers: Vec::new(),
        seeds: Vec::new(),
        listen: None,
        relay: None,
        only_peers: false,
        trusted_block: None,
        max_inbound: node::DEFAULT_MAX_INBOUND,
        rpc_listen: config.rpc_addr.clone(),
        stratum: None,
    };
    let (view, pool) = (Arc::clone(view), Settings::load(&config.datadir).pool);
    std::thread::Builder::new()
        .name("noeud".into())
        .spawn(move || {
            let seeds = seeds();
            let ready = |node: &Arc<Mutex<LocalNode>>| {
                let _ = NODE.set(Arc::clone(node));
                if pool {
                    start_pool(&view);
                }
            };
            if let Err(e) = node::run_with(NodeConfig { seeds, ..cfg }, ready) {
                stopped(e);
            }
        })
        .map(|_| ())
        .map_err(|e| format!("nœud : {e}"))
}
