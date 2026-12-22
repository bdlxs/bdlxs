//! Mode nœud : suit la chaîne jusqu'à la pointe en continu, sert le RPC, héberge le stratum
//! (templates locaux) et diffuse aux pairs les blocs minés ici.
//!
//! Limites : pas de relais de transactions (mempool vide : les blocs minés ne contiennent que la
//! coinbase) et pas d'écoute P2P entrante (le nœud se connecte aux pairs, il n'en accepte pas).

use crate::block::Block;
use crate::ibd;
use crate::mempool::Mempool;
use crate::message::{put_varint, Reader};
use crate::mining::{serve_rpc, LocalNode, LocalTemplateSource};
use crate::peer::{Peer, PeerErrorKind, PeerInfo};
use crate::pool::{serve_stratum, PoolConfig, PoolState};
use crate::store::{BlockStore, HeaderStore, UndoStore};
use crate::sync::{sync_headers, HeaderSink};
use crate::utxo_db::UtxoDb;
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Gestionnaire centralisé des pairs : capacités, santé, sélection.
pub struct PeerManager {
    peers: HashMap<SocketAddr, PeerInfo>,
}

impl PeerManager {
    /// Crée un PeerManager à partir d'une liste d'adresses initiales.
    pub fn new(initial_addrs: Vec<SocketAddr>) -> Self {
        let mut peers = HashMap::new();
        for addr in &initial_addrs {
            // On crée une entrée par défaut ; les capacités seront mises à jour à la première connexion.
            peers.insert(
                *addr,
                PeerInfo {
                    addr: *addr,
                    services: 0,
                    user_agent: String::new(),
                    start_height: 0,
                    last_seen: Instant::now(),
                    consecutive_failures: 0,
                    backoff_until: None,
                    is_archive: false,
                    in_use: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
                },
            );
        }
        PeerManager { peers }
    }

    /// Met à jour ou crée l'info du pair après une connexion réussie.
    fn update_from_peer(&mut self, peer: &Peer) {
        let info = self.peers.entry(peer.addr).or_insert_with(|| PeerInfo {
            addr: peer.addr,
            services: peer.services,
            user_agent: peer.user_agent.clone(),
            start_height: peer.start_height,
            last_seen: Instant::now(),
            consecutive_failures: 0,
            backoff_until: None,
            is_archive: peer.serves_blocks(),
            in_use: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        });
        info.services = peer.services;
        info.user_agent = peer.user_agent.clone();
        info.start_height = peer.start_height;
        info.is_archive = peer.serves_blocks();
        info.record_success();
    }

    /// Enregistre un échec pour un pair.
    fn record_failure(&mut self, addr: SocketAddr, kind: PeerErrorKind) {
        if let Some(info) = self.peers.get_mut(&addr) {
            info.record_failure(kind);
        }
    }

    /// Sélectionne le meilleur pair pour la synchronisation d'en-têtes.
    /// Préfère : archive sain > non-archive sain > archive en backoff > non-archive en backoff.
    fn pick_headers_peer(&self) -> Option<SocketAddr> {
        let mut candidates: Vec<_> = self.peers.values().collect();
        candidates.sort_by(|a, b| {
            // Priorité : peut servir headers (healthy) > en backoff
            let a_can = a.can_serve_headers();
            let b_can = b.can_serve_headers();
            match (a_can, b_can) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => {
                    // Parmi les sains : archive d'abord
                    let a_arch = a.is_archive;
                    let b_arch = b.is_archive;
                    match (a_arch, b_arch) {
                        (true, false) => std::cmp::Ordering::Less,
                        (false, true) => std::cmp::Ordering::Greater,
                        _ => a.last_seen.cmp(&b.last_seen).reverse(), // plus récent d'abord
                    }
                }
            }
        });
        candidates.first().map(|p| p.addr)
    }

    /// Sélectionne les meilleurs pairs pour le téléchargement de blocs (archive seulement).
    fn pick_block_peers(&self, max: usize) -> Vec<SocketAddr> {
        let mut candidates: Vec<_> = self
            .peers
            .values()
            .filter(|p| p.can_serve_blocks())
            .collect();
        candidates.sort_by(|a, b| {
            // Moins d'échecs, plus récent
            a.consecutive_failures
                .cmp(&b.consecutive_failures)
                .then_with(|| a.last_seen.cmp(&b.last_seen).reverse())
        });
        candidates.into_iter().take(max).map(|p| p.addr).collect()
    }

    /// Sélectionne les meilleurs pairs pour le relais (archive seulement, sains).
    fn pick_relay_peers(&self, max: usize) -> Vec<SocketAddr> {
        self.pick_block_peers(max)
    }
}

pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub peers: Vec<SocketAddr>,
    /// Adresse du serveur RPC (garder 127.0.0.1 : il n'y a pas d'authentification).
    pub rpc_listen: String,
    pub stratum: Option<PoolConfig>,
}

pub fn open_node(dir: &Path) -> Result<LocalNode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let headers =
        HeaderStore::open(&dir.join("headers.dat")).map_err(|e| format!("headers.dat : {e}"))?;
    let mut blocks =
        BlockStore::open(&dir.join("blocks")).map_err(|e| format!("blocks/ : {e}"))?;
    if !blocks.have(0) {
        let g = crate::genesis::genesis_block(crate::params::chain());
        blocks.put(0, &g.serialize(true)).map_err(|e| format!("genesis : {e}"))?;
        blocks.sync().map_err(|e| format!("genesis : {e}"))?;
    }
    let undos = UndoStore::open(&dir.join("undo")).map_err(|e| format!("undo/ : {e}"))?;
    let utxo = UtxoDb::open(&dir.join("utxo.redb")).map_err(|e| format!("utxo.redb : {e}"))?;
    Ok(LocalNode {
        headers,
        blocks,
        undos,
        utxo,
        mempool: Mempool::new(),
        pending_relay: Vec::new(),
        synced_at: None,
    })
}

/// Un cycle : en-têtes depuis un pair, puis blocs jusqu'à la pointe (réorgs comprises).
pub fn sync_cycle(node: &Arc<Mutex<LocalNode>>, peer_mgr: &mut PeerManager) -> Result<(), String> {
    let mut n = node.lock().unwrap();
    {
        let LocalNode {
            headers,
            blocks,
            undos,
            utxo,
            ..
        } = &mut *n;

        // Phase 1 : synchronisation des en-têtes
        let mut ok = false;
        let mut last_logged = 0u32;
        let mut tried = 0;
        const MAX_HEADERS_TRIES: usize = 3;

        while !ok && tried < MAX_HEADERS_TRIES {
            tried += 1;
            let Some(addr) = peer_mgr.pick_headers_peer() else {
                return Err("aucun pair disponible pour les en-têtes".into());
            };
            eprintln!("  en-têtes : connexion à {addr} …");
            match Peer::connect(addr) {
                Ok(mut p) => match sync_headers(&mut p, &mut *headers, |h| {
                    let n = HeaderSink::height(h);
                    if n / 50_000 != last_logged / 50_000 {
                        eprintln!("  en-têtes : {n}");
                    }
                    last_logged = n;
                }) {
                    Ok(_) => {
                        peer_mgr.update_from_peer(&p);
                        ok = true;
                    }
                    Err(e) => {
                        eprintln!("  {addr} : {e}");
                        peer_mgr.record_failure(addr, PeerErrorKind::from_string(&e));
                    }
                },
                Err(e) => {
                    eprintln!("  {addr} : {e}");
                    peer_mgr.record_failure(addr, PeerErrorKind::from_io_error(&e));
                }
            }
        }
        if !ok {
            return Err(
                "aucun pair n'a répondu pour les en-têtes après plusieurs tentatives".into(),
            );
        }
        headers
            .flush()
            .map_err(|e| format!("flush en-têtes : {e}"))?;
        set_headers_height(HeaderSink::height(&*headers) as u32);

        // Phase 2 : IBD parallèle (blocs)
        let before = utxo.height();
        let block_peers = peer_mgr.pick_block_peers(8);
        if block_peers.is_empty() {
            return Err("aucun pair d'archive disponible pour l'IBD".into());
        }
        ibd::run_parallel(
            &block_peers,
            headers,
            blocks,
            undos,
            utxo,
            |h, _| {
                set_utxo_height(h as u32);
                eprintln!("  bloc {h}");
            },
            |addr, event, error_kind| {
                use crate::ibd::PeerEvent;
                match event {
                    PeerEvent::Connected => {
                        // Connexion réussie : actualiser last_seen et réinitialiser échecs
                        if let Some(info) = peer_mgr.peers.get_mut(&addr) {
                            info.record_success();
                        }
                    }
                    PeerEvent::ConnectionFailed => {
                        peer_mgr.record_failure(addr, error_kind);
                    }
                    PeerEvent::ProtocolError => {
                        peer_mgr.record_failure(addr, error_kind);
                    }
                    PeerEvent::JobCompleted => {
                        // Succès d'un lot de blocs
                        if let Some(info) = peer_mgr.peers.get_mut(&addr) {
                            info.record_success();
                        }
                    }
                    PeerEvent::JobFailed => {
                        peer_mgr.record_failure(addr, error_kind);
                    }
                }
            },
        )
        .map_err(|e| e.to_string())?;
        set_utxo_height(utxo.height() as u32);
        if utxo.height() != before {
            eprintln!(
                "à jour : bloc {} ({})",
                utxo.height(),
                crate::header::internal_to_hex(&utxo.tip())
            );
        }
    }
    n.synced_at = Some(Instant::now());
    Ok(())
}

/// Annonce un bloc à un pair (`inv`) et le lui envoie quand il le demande (`getdata`).
fn relay_block_to_peer(
    peer_mgr: &mut PeerManager,
    addr: SocketAddr,
    block: &Block,
) -> io::Result<()> {
    let mut peer = Peer::connect(addr)?;
    let hash = block.header.hash();
    let mut inv = Vec::new();
    put_varint(&mut inv, 1);
    inv.extend_from_slice(&2u32.to_le_bytes()); // MSG_BLOCK
    inv.extend_from_slice(&hash);
    peer.send("inv", &inv)?;

    let deadline = Instant::now() + Duration::from_secs(40);
    while Instant::now() < deadline {
        let (cmd, payload) = peer.recv()?;
        match cmd.as_str() {
            "ping" => peer.send("pong", &payload)?,
            "getdata" => {
                let mut r = Reader::new(&payload);
                let count = r.varint()? as usize;
                for _ in 0..count {
                    let kind = r.u32()?;
                    let h = r.take(32)?;
                    if kind & 0x3fff_ffff == 2 && h == hash {
                        let with_witness = kind & 0x4000_0000 != 0;
                        peer.send("block", &block.serialize(with_witness))?;
                        peer_mgr.update_from_peer(&peer);
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "le pair n'a pas demandé le bloc",
    ))
}

/// Version publique simple pour les tests et la compatibilité (sans PeerManager).
pub fn relay_block(addr: SocketAddr, block: &Block) -> io::Result<()> {
    let mut peer = Peer::connect(addr)?;
    let hash = block.header.hash();
    let mut inv = Vec::new();
    put_varint(&mut inv, 1);
    inv.extend_from_slice(&2u32.to_le_bytes()); // MSG_BLOCK
    inv.extend_from_slice(&hash);
    peer.send("inv", &inv)?;

    let deadline = Instant::now() + Duration::from_secs(40);
    while Instant::now() < deadline {
        let (cmd, payload) = peer.recv()?;
        match cmd.as_str() {
            "ping" => peer.send("pong", &payload)?,
            "getdata" => {
                let mut r = Reader::new(&payload);
                let count = r.varint()? as usize;
                for _ in 0..count {
                    let kind = r.u32()?;
                    let h = r.take(32)?;
                    if kind & 0x3fff_ffff == 2 && h == hash {
                        let with_witness = kind & 0x4000_0000 != 0;
                        peer.send("block", &block.serialize(with_witness))?;
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "le pair n'a pas demandé le bloc",
    ))
}

pub fn run(cfg: NodeConfig) -> Result<(), String> {
    let node = Arc::new(Mutex::new(open_node(&cfg.data_dir)?));
    let mut peer_mgr = PeerManager::new(cfg.peers.clone());
    {
        let n = node.lock().unwrap();
        eprintln!(
            "reprise : {} en-têtes, UTXO à la hauteur {}",
            HeaderSink::height(&n.headers),
            n.utxo.height()
        );
    }

    {
        let n = node.lock().unwrap();
        set_headers_height(HeaderSink::height(&n.headers) as u32);
        set_utxo_height(n.utxo.height() as u32);
    }

    let rpc_addr = cfg.rpc_listen.clone();
    let rpc_node = Arc::clone(&node);
    let rpc_listener_ok =
        std::net::TcpListener::bind(&rpc_addr).map_err(|e| format!("RPC {rpc_addr} : {e}"))?;
    drop(rpc_listener_ok);
    std::thread::spawn(move || {
        if let Err(e) = serve_rpc(&rpc_addr, rpc_node) {
            eprintln!("serveur RPC : {e}");
        }
    });
    eprintln!("RPC à l'écoute sur {}", cfg.rpc_listen);

    if let Some(pool_cfg) = cfg.stratum {
        let state = Arc::new(Mutex::new(PoolState::new(
            pool_cfg,
            Box::new(LocalTemplateSource::new(Arc::clone(&node))),
        )));
        std::thread::spawn(move || {
            if let Err(e) = serve_stratum(state) {
                eprintln!("serveur stratum : {e}");
            }
        });
    }

    loop {
        if let Err(e) = sync_cycle(&node, &mut peer_mgr) {
            eprintln!("cycle de synchro : {e}");
            std::thread::sleep(Duration::from_secs(10));
            continue;
        }
        let pending = std::mem::take(&mut node.lock().unwrap().pending_relay);
        for b in pending {
            let mut sent = 0;
            let relay_peers = peer_mgr.pick_relay_peers(8);
            for addr in relay_peers {
                match relay_block_to_peer(&mut peer_mgr, addr, &b) {
                    Ok(()) => sent += 1,
                    Err(e) => {
                        eprintln!("  relais vers {addr} : {e}");
                        peer_mgr.record_failure(addr, PeerErrorKind::from_io_error(&e));
                    }
                }
            }
            eprintln!(
                "bloc {} diffusé à {sent} pair(s)",
                crate::header::internal_to_hex(&b.header.hash())
            );
        }
        std::thread::sleep(Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{read_message, write_message};
    use crate::params;
    use std::net::TcpListener;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("monnaie-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn genesis_stored_at_height_zero() {
        let dir = temp_dir("genesis");
        let mut n = open_node(&dir).unwrap();
        let g = crate::genesis::genesis_block(params::chain());
        assert_eq!(n.blocks.get(0).unwrap(), Some(g.serialize(true)));
        assert_eq!(HeaderSink::height(&n.headers), 0);
        assert_eq!(n.utxo.height(), 0);
        assert_eq!(n.utxo.tip(), g.header.hash());
        drop(n);
        // Rouvrir ne réécrit rien et garde le même état.
        let mut n = open_node(&dir).unwrap();
        assert_eq!(n.blocks.get(0).unwrap(), Some(g.serialize(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_block_announces_then_sends_on_getdata() {
        let blk = Block {
            header: crate::header::BlockHeader::genesis(),
            txs: vec![],
        };
        let hash = blk.header.hash();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (cmd, _) = read_message(&mut s, params::chain().magic).unwrap();
            assert_eq!(cmd, "version");
            // version minimale : 4+8+8+26+26+8 + var_str vide + height + relay
            let mut v = Vec::new();
            v.extend_from_slice(&70015i32.to_le_bytes());
            v.extend_from_slice(&1u64.to_le_bytes());
            v.extend_from_slice(&0i64.to_le_bytes());
            v.extend_from_slice(&[0u8; 52]);
            v.extend_from_slice(&0u64.to_le_bytes());
            v.push(0);
            v.extend_from_slice(&0i32.to_le_bytes());
            v.push(0);
            write_message(&mut s, params::chain().magic, "version", &v).unwrap();
            write_message(&mut s, params::chain().magic, "verack", &[]).unwrap();
            loop {
                let (cmd, payload) = read_message(&mut s, params::chain().magic).unwrap();
                if cmd == "inv" {
                    assert_eq!(&payload[5..37], &hash[..]);
                    let mut gd = Vec::new();
                    put_varint(&mut gd, 1);
                    gd.extend_from_slice(&0x4000_0002u32.to_le_bytes()); // MSG_WITNESS_BLOCK
                    gd.extend_from_slice(&hash);
                    write_message(&mut s, params::chain().magic, "getdata", &gd).unwrap();
                } else if cmd == "block" {
                    return payload;
                }
            }
        });
        relay_block(addr, &blk).unwrap();
        let got = t.join().unwrap();
        assert_eq!(got, blk.serialize(true));
    }
}

static HEADERS_HEIGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static UTXO_HEIGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_headers_height(h: u32) {
    HEADERS_HEIGHT.store(h, std::sync::atomic::Ordering::Relaxed);
}
pub fn set_utxo_height(h: u32) {
    UTXO_HEIGHT.store(h, std::sync::atomic::Ordering::Relaxed);
}
pub fn headers_height() -> u32 {
    HEADERS_HEIGHT.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn utxo_height() -> u32 {
    UTXO_HEIGHT.load(std::sync::atomic::Ordering::Relaxed)
}
