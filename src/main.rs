//! monnaie : nœud, Stratum solo et portefeuille.
use monnaie::{header::internal_to_hex, node, params, pool::PoolConfig};
use std::net::{SocketAddr, ToSocketAddrs};

/// Comme celle de Rust, dans la langue choisie.
macro_rules! eprintln {
    ($($t:tt)*) => { ::std::eprintln!("{}", monnaie::lang::tr(::std::format!($($t)*))) };
}

struct NodeArgs {
    /// Écoute du Stratum (`--stratum`).
    listen: Option<String>,
    /// Mineurs venus par un relais (`--stratum-relay`).
    stratum_relay: Option<String>,
    /// Mineurs par processeur, en RandomX (`--cpu-stratum`).
    cpu_stratum: Option<String>,
    /// Écoute P2P (`--listen`).
    p2p_listen: Option<String>,
    /// Écoute pour un relais (`--relay-listen`).
    relay_listen: Option<String>,
    only_peers: bool,
    max_inbound: usize,
    payout: Option<String>,
    diff: f64,
    min_diff: f64,
    node: bool,
    datadir: String,
    rpc_listen: Option<String>,
    zmq_hashblock: Option<SocketAddr>,
    peers: Vec<String>,
    trusted_block: Option<(u32, monnaie::header::Hash256)>,
}

impl Default for NodeArgs {
    fn default() -> Self {
        NodeArgs {
            listen: None,
            stratum_relay: None,
            cpu_stratum: None,
            p2p_listen: None,
            relay_listen: None,
            only_peers: false,
            max_inbound: node::DEFAULT_MAX_INBOUND,
            payout: None,
            diff: 1024.0,
            min_diff: monnaie::pool::DEFAULT_MIN_DIFFICULTY,
            node: false,
            datadir: "monnaie-data".into(),
            rpc_listen: None,
            zmq_hashblock: None,
            peers: Vec::new(),
            trusted_block: None,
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
    let address = |option: &str, l: &str| -> SocketAddr {
        l.parse().unwrap_or_else(|e| {
            eprintln!(
                "{option} {l} : {e} (attendu IP:PORT, par exemple 0.0.0.0:{})",
                params::chain().p2p_port
            );
            std::process::exit(1)
        })
    };
    let p2p_listen = a.p2p_listen.as_deref().map(|l| address("--listen", l));
    let relay = a
        .relay_listen
        .as_deref()
        .map(|l| address("--relay-listen", l));
    if let Some(l) = &a.stratum_relay {
        if !address("--stratum-relay", l).ip().is_loopback() || a.listen.is_none() {
            eprintln!("--stratum-relay : 127.0.0.1:PORT attendu, avec --stratum");
            std::process::exit(1);
        }
    }
    if let Some(l) = &a.cpu_stratum {
        address("--cpu-stratum", l);
        if params::cpu().is_none() {
            eprintln!("--cpu-stratum : pas encore de blocs RandomX sur ce réseau");
            std::process::exit(1);
        }
    }
    // Une commission pour chaque porte : SHA-256d et processeurs.
    let fee_script = |variable: &str| {
        std::env::var_os(variable).map(|address| {
            let address = address.to_str();
            address
                .and_then(|a| monnaie::address::script_from_address(a).ok())
                .unwrap_or_else(|| {
                    eprintln!("{variable} : adresse de commission invalide");
                    std::process::exit(1)
                })
        })
    };
    let pool_tag = monnaie::pool_id::configured_tag().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let stratum = a.listen.clone().map(|listen| {
        let payout_script = a
            .payout
            .as_deref()
            .map(|p| {
                monnaie::address::script_from_address(p).unwrap_or_else(|e| {
                    eprintln!("--payout : {e}");
                    std::process::exit(1)
                })
            })
            .unwrap_or_default();
        PoolConfig {
            fee_script: fee_script("BDL_POOL_FEE_ADDRESS"),
            listen_addr: listen,
            relay_addr: a.stratum_relay.clone(),
            payout_script,
            share_difficulty: a.diff,
            min_difficulty: a.min_diff,
            pool_tag: pool_tag.clone(),
        }
    });
    let cfg = node::NodeConfig {
        data_dir: a.datadir.into(),
        peers,
        seeds: Vec::new(),
        listen: p2p_listen,
        relay,
        only_peers: a.only_peers,
        max_inbound: a.max_inbound,
        trusted_block: a.trusted_block,
        rpc_listen: a
            .rpc_listen
            .unwrap_or_else(|| format!("127.0.0.1:{}", params::chain().rpc_port)),
        stratum,
        zmq_hashblock: a.zmq_hashblock,
        cpu_stratum: a
            .cpu_stratum
            .map(|listen_addr| monnaie::cpu_pool::CpuPoolConfig {
                listen_addr,
                pool_tag,
                fee_script: fee_script("BDL_CPU_FEE_ADDRESS"),
            }),
    };
    if let Err(e) = node::run(cfg) {
        eprintln!("nœud : {e}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage : monnaie --node [--testnet | --regtest [--asert-height N [--slow-height N]] [--randomx-height N [--cpu-stratum IP:PORT]] [--max-split SECONDES]] [--datadir DOSSIER] [--rpc-listen 127.0.0.1:PORT] \
         [--stratum IP:PORT --stratum-relay 127.0.0.1:PORT --payout ADRESSE --diff N --min-diff N]\n\
         \x20              [--listen IP:PORT] [--max-inbound N] [--peer IP:PORT]... [--only-peers] [--relay-listen 127.0.0.1:PORT] [--trusted-block HAUTEUR:HASH] [--zmqpubhashblock tcp://IP:PORT]\n\
         \x20       monnaie --mine-genesis --main|--testnet|--regtest --time UNIX --message TEXTE\n\
         \x20       monnaie wallet new|address|balance|password|words|move|restore|search|send ADRESSE MONTANT [--fee-rate N] [--testnet|--regtest] [--datadir D] [--rpc IP:PORT]\n\
         \x20       monnaie chain list | choose HASH [--testnet|--regtest] [--datadir D] [--rpc IP:PORT]\n\
         \x20       monnaie web IP:PORT [SERVEUR_DE_MINAGE:PORT] [--testnet|--regtest] [--rpc IP:PORT]\n\
         \x20       monnaie --version"
    );
    std::process::exit(2)
}

/// `--mine-genesis --main|--testnet|--regtest --time UNIX --message TEXTE` : affiche les valeurs du genesis.
fn run_mine_genesis(network: params::Network, time: u32, message: &str) {
    let p = params::params_for(network);
    let (time, nonce, hash) = monnaie::genesis::mine_genesis(p, time, message);
    let root = monnaie::genesis::genesis_header(p, time, message).merkle_root;
    println!("genesis_time: {time},");
    println!("genesis_nonce: {nonce},");
    println!("genesis_message: {message:?},");
    println!("genesis_merkle_root: \"{}\",", internal_to_hex(&root));
    println!("genesis_hash: \"{}\",", internal_to_hex(&hash));
}

/// Options des commandes qui parlent à un nœud, et mots restants.
struct ClientArgs {
    network: params::Network,
    datadir: std::path::PathBuf,
    rpc_addr: String,
    words: Vec<String>,
}

fn client_args(args: Vec<String>) -> ClientArgs {
    let mut network = params::Network::Main;
    let mut datadir: Option<String> = None;
    let mut rpc_addr: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if let Some(n) = params::Network::from_flag(&a) {
            network = n;
            continue;
        }
        match a.as_str() {
            "--datadir" => datadir = it.next(),
            "--rpc" => rpc_addr = it.next(),
            _ => words.push(a),
        }
    }
    params::select(network);
    ClientArgs {
        network,
        datadir: datadir.unwrap_or_else(|| "monnaie-data".into()).into(),
        rpc_addr: rpc_addr.unwrap_or_else(|| format!("127.0.0.1:{}", params::chain().rpc_port)),
        words,
    }
}

/// `monnaie chain list | choose HASH [--testnet|--regtest] [--datadir DOSSIER] [--rpc IP:PORT]`
fn run_chain(args: Vec<String>) -> ! {
    let a = client_args(args);
    let words: Vec<&str> = a.words.iter().map(String::as_str).collect();
    let call = |method: &str, params: serde_json::Value, pass: String| {
        monnaie::rpc_client::RpcClient::new(monnaie::rpc_client::RpcConfig {
            addr: a.rpc_addr.clone(),
            user: monnaie::rpcauth::USER.into(),
            pass,
        })
        .call(method, params)
    };
    let res = match words[..] {
        ["list"] => call("getchains", serde_json::json!([]), String::new()),
        ["choose", hash] => monnaie::rpcauth::read(&a.datadir)
            .and_then(|pass| call("choosechain", serde_json::json!([hash]), pass)),
        _ => usage(),
    };
    match res {
        Ok(v) => {
            println!("{v:#}");
            std::process::exit(0)
        }
        Err(e) => {
            eprintln!("chaîne : {e}");
            std::process::exit(1)
        }
    }
}

/// `monnaie web IP:PORT [ADRESSE_STRATUM_PUBLIQUE] [--testnet|--regtest] [--rpc IP:PORT]`
fn run_web(args: Vec<String>) -> ! {
    let a = client_args(args);
    let (listen, stratum) = match &a.words[..] {
        [l] => (l, None),
        [l, s] => (l, Some(s.clone())),
        _ => usage(),
    };
    let listener = std::net::TcpListener::bind(listen).unwrap_or_else(|e| {
        eprintln!("web {listen} : {e}");
        std::process::exit(1)
    });
    eprintln!("page de la pool sur http://{listen}");
    monnaie::web::run(listener, a.rpc_addr, stratum);
    std::process::exit(1)
}

/// `monnaie wallet COMMANDE... [--testnet|--regtest] [--datadir DOSSIER] [--rpc IP:PORT]`
fn run_wallet(args: Vec<String>) -> ! {
    let a = client_args(args);
    let path = a.datadir.join("wallet.json");
    let rpc = monnaie::rpc_client::RpcClient::new(monnaie::rpc_client::RpcConfig {
        addr: a.rpc_addr,
        user: String::new(),
        pass: String::new(),
    });
    let words: Vec<&str> = a.words.iter().map(String::as_str).collect();
    match monnaie::wallet::run_command(&words, &path, a.network.name(), Some(&rpc)) {
        Ok(out) => {
            print!("{}", monnaie::lang::tr(out));
            std::process::exit(0)
        }
        Err(e) => {
            eprintln!("portefeuille : {e}");
            std::process::exit(1)
        }
    }
}

fn main() {
    // Anglais, sauf demande : `BDLXS_LANG=fr`.
    let french = std::env::var("BDLXS_LANG").is_ok_and(|l| l.to_lowercase().starts_with("fr"));
    monnaie::lang::set_english(!french);
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        raw.first().map(String::as_str),
        Some("--version" | "-version" | "-V")
    ) {
        println!("BDLXS monnaie v{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if raw.first().map(String::as_str) == Some("wallet") {
        run_wallet(raw[1..].to_vec());
    }
    if raw.first().map(String::as_str) == Some("chain") {
        run_chain(raw[1..].to_vec());
    }
    if raw.first().map(String::as_str) == Some("web") {
        run_web(raw[1..].to_vec());
    }
    let mut a = NodeArgs::default();
    let mut network = params::Network::Main;
    let mut asert_height: Option<u32> = None;
    let mut slow_height: Option<u32> = None;
    let mut max_split: Option<u32> = None;
    let mut randomx_height: Option<u32> = None;
    let mut mine_genesis = false;
    let mut time: Option<u32> = None;
    let mut message: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(n) = params::Network::from_flag(&arg) {
            network = n;
            continue;
        }
        let zmq = arg
            .strip_prefix("--zmqpubhashblock=")
            .or_else(|| arg.strip_prefix("-zmqpubhashblock="))
            .map(str::to_owned)
            .or_else(|| (arg == "--zmqpubhashblock").then(|| args.next().unwrap_or_default()));
        if let Some(value) = zmq {
            a.zmq_hashblock = Some(
                value
                    .strip_prefix("tcp://")
                    .and_then(|addr| addr.parse::<SocketAddr>().ok())
                    .filter(|addr| addr.port() != 0)
                    .unwrap_or_else(|| {
                        eprintln!("--zmqpubhashblock : adresse invalide (attendu tcp://IP:PORT, port non nul) : {value}");
                        std::process::exit(1)
                    }),
            );
            continue;
        }
        let mut val = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} attend une valeur");
                usage()
            })
        };
        match arg.as_str() {
            "--node" => a.node = true,
            "--asert-height" => {
                asert_height = Some(val("--asert-height").parse().unwrap_or_else(|_| {
                    eprintln!("--asert-height attend une hauteur de bloc");
                    usage()
                }))
            }
            "--slow-height" => {
                slow_height = Some(val("--slow-height").parse().unwrap_or_else(|_| {
                    eprintln!("--slow-height attend une hauteur de bloc");
                    usage()
                }))
            }
            "--randomx-height" => {
                randomx_height = Some(val("--randomx-height").parse().unwrap_or_else(|_| {
                    eprintln!("--randomx-height attend une hauteur de bloc");
                    usage()
                }))
            }
            "--max-split" => {
                max_split = Some(val("--max-split").parse().unwrap_or_else(|_| {
                    eprintln!("--max-split attend un nombre de secondes");
                    usage()
                }))
            }
            "--mine-genesis" => mine_genesis = true,
            "--message" => message = Some(val("--message")),
            "--time" => {
                time = Some(val("--time").parse().unwrap_or_else(|_| {
                    eprintln!("--time attend un horodatage Unix");
                    usage()
                }))
            }
            "--datadir" => a.datadir = val("--datadir"),
            "--rpc-listen" => a.rpc_listen = Some(val("--rpc-listen")),
            "--cpu-stratum" => a.cpu_stratum = Some(val("--cpu-stratum")),
            "--stratum" => a.listen = Some(val("--stratum")),
            "--stratum-relay" => a.stratum_relay = Some(val("--stratum-relay")),
            "--payout" => a.payout = Some(val("--payout")),
            "--peer" => a.peers.push(val("--peer")),
            "--listen" => a.p2p_listen = Some(val("--listen")),
            "--relay-listen" => a.relay_listen = Some(val("--relay-listen")),
            "--only-peers" => a.only_peers = true,
            "--trusted-block" => {
                let v = val("--trusted-block");
                let block = v.split_once(':').and_then(|(height, hash)| {
                    let height = height.parse().ok().filter(|h| *h > 0)?;
                    Some((height, monnaie::finality::parse_hash(hash)?))
                });
                a.trusted_block = Some(block.unwrap_or_else(|| {
                    eprintln!("--trusted-block attend HAUTEUR:HASH");
                    usage()
                }))
            }
            "--max-inbound" => {
                a.max_inbound = val("--max-inbound").parse().unwrap_or_else(|_| {
                    eprintln!("--max-inbound attend un nombre");
                    usage()
                })
            }
            "--min-diff" => {
                a.min_diff = val("--min-diff").parse().unwrap_or_else(|_| {
                    eprintln!("--min-diff attend un nombre");
                    usage()
                })
            }
            "--diff" => {
                a.diff = val("--diff").parse().unwrap_or_else(|_| {
                    eprintln!("--diff attend un nombre");
                    usage()
                })
            }
            _ => usage(),
        }
    }
    params::select(network);
    let set = [
        asert_height.map(params::set_asert_height),
        slow_height.map(params::set_slow_height),
        max_split.map(params::set_max_split),
        randomx_height.map(params::set_cpu_height),
    ];
    if let Some(Err(e)) = set.into_iter().flatten().find(|r| r.is_err()) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    if mine_genesis {
        match (time, message) {
            (Some(t), Some(m)) => run_mine_genesis(network, t, &m),
            _ => {
                eprintln!("--mine-genesis demande --time et --message");
                usage()
            }
        }
        return;
    }
    if !a.node {
        usage();
    }
    if let Err(e) = monnaie::genesis::check_genesis_published(params::chain()) {
        eprintln!("nœud : {e}");
        std::process::exit(1);
    }
    run_node(a);
}
