//! monnaie : nœud, Stratum solo et portefeuille.
use monnaie::{header::PowKind, node, pool::PoolConfig};
use std::net::{SocketAddr, ToSocketAddrs};

struct NodeArgs {
    listen: Option<String>,
    payout: Option<String>,
    diff: f64,
    node: bool,
    datadir: String,
    rpc_listen: String,
    peers: Vec<String>,
}

impl Default for NodeArgs {
    fn default() -> Self {
        NodeArgs {
            listen: None,
            payout: None,
            diff: 1024.0,
            node: false,
            datadir: "monnaie-data".into(),
            rpc_listen: "127.0.0.1:62457".into(),
            peers: Vec::new(),
        }
    }
}

fn run_node(a: NodeArgs) {
    let peers: Vec<SocketAddr> = a
        .peers
        .iter()
        .flat_map(|p| {
            p.to_socket_addrs().unwrap_or_else(|e| {
                eprintln!("--peer {p} : {e}");
                std::process::exit(1)
            })
        })
        .collect();
    let stratum = a.listen.clone().map(|listen| {
        let payout_script = a
            .payout
            .as_deref()
            .map(|p| {
                monnaie::hive::payout_script_from_address(p).unwrap_or_else(|e| {
                    eprintln!("--payout : {e}");
                    std::process::exit(1)
                })
            })
            .unwrap_or_default();
        PoolConfig {
            listen_addr: listen,
            payout_script,
            algo: PowKind::Sha256d,
            share_difficulty: a.diff,
            pool_fee_bps: 0,
            pplns_window: 1000,
            pool_tag: b"/monnaie/".to_vec(),
        }
    });
    let cfg = node::NodeConfig {
        data_dir: a.datadir.into(),
        peers,
        rpc_listen: a.rpc_listen,
        stratum,
    };
    if let Err(e) = node::run(cfg) {
        eprintln!("nœud : {e}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage : monnaie --node [--datadir DOSSIER] [--rpc-listen IP:PORT] \
         [--stratum IP:PORT --payout ADRESSE --diff N] [--peer IP:PORT]..."
    );
    std::process::exit(2)
}

fn main() {
    let mut a = NodeArgs::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} attend une valeur");
                usage()
            })
        };
        match arg.as_str() {
            "--node" => a.node = true,
            "--datadir" => a.datadir = val("--datadir"),
            "--rpc-listen" => a.rpc_listen = val("--rpc-listen"),
            "--stratum" => a.listen = Some(val("--stratum")),
            "--payout" => a.payout = Some(val("--payout")),
            "--peer" => a.peers.push(val("--peer")),
            "--diff" => {
                a.diff = val("--diff").parse().unwrap_or_else(|_| {
                    eprintln!("--diff attend un nombre");
                    usage()
                })
            }
            _ => usage(),
        }
    }
    if !a.node {
        usage();
    }
    run_node(a);
}
