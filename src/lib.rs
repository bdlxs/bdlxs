//! monnaie : nœud sha256d, Stratum solo et portefeuille (dérivé de lcc-light).
//! Paramètres de chaîne, consensus, réseau entre nœuds, état persistant, Stratum, portefeuille.

/// Comme celle de Rust, dans la langue choisie (`lang::tr`).
macro_rules! eprintln {
    ($($t:tt)*) => { ::std::eprintln!("{}", $crate::lang::tr(::std::format!($($t)*))) };
}

pub mod addrbook;
pub mod address;
pub mod block;
pub mod chainstate;
pub mod consensus;
pub mod cpu_pool;
pub mod explorer;
pub mod finality;
pub mod genesis;
pub mod header;
pub mod headertree;
pub mod lang;
pub mod mempool;
pub mod message;
pub mod mining;
pub mod net;
pub mod node;
pub mod p2p;
pub mod params;
pub mod peerlogic;
pub mod pool;
pub mod pool_id;
pub mod pow;
pub mod randomx;
pub mod rpc_client;
pub mod rpcauth;
pub mod script;
pub mod store;
pub mod tx;
pub mod utxo;
pub mod utxo_db;
pub mod wallet;
pub mod walletlock;
// Le site contient le module du navigateur : pas l'inverse.
#[cfg(not(target_arch = "wasm32"))]
pub mod web;
pub mod words;
#[cfg(not(target_arch = "wasm32"))]
pub mod zmq;
