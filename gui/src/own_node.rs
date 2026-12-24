//! Le nœud lancé avec la fenêtre, comme dans Bitcoin Core. Si un nœud tourne déjà sur cette
//! machine, la fenêtre s'en sert et n'en lance pas d'autre.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monnaie::node::{self, NodeConfig};
use monnaie::params::{self, Network};

use crate::engine::{Config, View};

/// Nœud public de départ, et son adresse si un filtre DNS bloque le nom. Les autres nœuds se
/// découvrent ensuite, et sont retenus dans `peers.dat`.
const FIRST: [&str; 2] = ["node.bdl-pool.com:29650", "13.143.243.147:29650"];

/// Fil de la fenêtre et fil du portefeuille : leurs pannes ne sont pas celles du nœud.
pub const WALLET_THREAD: &str = "portefeuille";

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
    std::thread::Builder::new()
        .name("noeud".into())
        .spawn(move || {
            let seeds = seeds();
            if let Err(e) = node::run(NodeConfig { seeds, ..cfg }) {
                stopped(e);
            }
        })
        .map(|_| ())
        .map_err(|e| format!("nœud : {e}"))
}
