//! Mode nœud : ouvre l'état sur disque, sert le RPC (127.0.0.1) et le Stratum (réseau local),
//! et démarre le réseau entre nœuds (`net`) dès qu'un pair ou une écoute est configuré.
//! Sans pair ni écoute : mode solo de l'étape 1, inchangé.

use crate::block::Block;
use crate::header::Hash256;
use crate::mempool::Mempool;
use crate::mining::{serve_rpc, LocalNode, LocalTemplateSource};
use crate::pool::{start_stratum, PoolConfig, PoolState};
use crate::store::{BlockStore, HeaderSink, HeaderStore, UndoStore};
use crate::utxo_db::UtxoDb;
use std::io;
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub peers: Vec<SocketAddr>,
    /// Nœuds publics de départ, sans confiance particulière (`NetConfig::seeds`).
    pub seeds: Vec<SocketAddr>,
    /// Écoute P2P (`--listen`) ; aucune par défaut.
    pub listen: Option<SocketAddr>,
    /// Écoute pour le programme d'un relais, sur cette machine (`--relay-listen`).
    pub relay: Option<SocketAddr>,
    /// N'appelle que `peers` (`--only-peers`).
    pub only_peers: bool,
    /// Bloc que la chaîne doit contenir (`--trusted-block HAUTEUR:HASH`).
    pub trusted_block: Option<(u32, Hash256)>,
    /// Pairs entrants au plus (`--max-inbound`).
    pub max_inbound: usize,
    /// Adresse du serveur RPC (garder 127.0.0.1 : il n'y a pas d'authentification).
    pub rpc_listen: String,
    pub zmq_hashblock: Option<SocketAddr>,
    pub stratum: Option<PoolConfig>,
    /// Porte de minage des processeurs (`--cpu-stratum IP:PORT`).
    pub cpu_stratum: Option<crate::cpu_pool::CpuPoolConfig>,
}

pub fn open_node(dir: &Path) -> Result<LocalNode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let net_file = dir.join("network");
    match std::fs::read_to_string(&net_file) {
        Ok(found) if found.trim() == crate::params::chain().network.name() => {}
        Ok(found) => {
            return Err(format!(
                "{} : dossier de données d'un autre réseau ({}, attendu {})",
                dir.display(),
                found.trim(),
                crate::params::chain().network.name()
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::write(
                &net_file,
                format!("{}\n", crate::params::chain().network.name()),
            )
            .map_err(|e| format!("{} : {e}", net_file.display()))?;
        }
        Err(e) => return Err(format!("{} : {e}", net_file.display())),
    }
    let headers =
        HeaderStore::open(&dir.join("headers.dat")).map_err(|e| format!("headers.dat : {e}"))?;
    let mut blocks = BlockStore::open(&dir.join("blocks")).map_err(|e| format!("blocks/ : {e}"))?;
    if !blocks.have(0) {
        let g = crate::genesis::genesis_block(crate::params::chain());
        blocks
            .put(0, &g.serialize(true))
            .map_err(|e| format!("genesis : {e}"))?;
        blocks.sync().map_err(|e| format!("genesis : {e}"))?;
    }
    let undos = UndoStore::open(&dir.join("undo")).map_err(|e| format!("undo/ : {e}"))?;
    let utxo = UtxoDb::open(&dir.join("utxo.redb")).map_err(|e| format!("utxo.redb : {e}"))?;
    let mut headers = headers;
    reconcile_headers(&mut headers, &mut blocks, &utxo)?;
    check_asert_history(&mut headers)?;
    let mut tree = crate::headertree::HeaderTree::from_store(&mut headers)
        .map_err(|e| format!("headers.dat : {e}"))?;
    let finality = crate::finality::Finality::open(dir, &mut tree);
    Ok(LocalNode {
        #[cfg(not(target_arch = "wasm32"))]
        zmq: None,
        finality,
        headers,
        blocks,
        undos,
        utxo,
        mempool: Mempool::new(),
        tree,
        side_blocks: crate::chainstate::BlockCache::new(&dir.join("side")),
        undone: None,
        pending_relay: Vec::new(),
        pending_tx_relay: Vec::new(),
        local_txs: std::collections::HashMap::new(),
        peer_wait: None,
        retry_wait: None,
        sync_watch: None,
        peer_view: None,
        started: std::time::Instant::now(),
        tx_index: Default::default(),
        rpc_password: None,
        pool_stats: None,
        cpu_stats: None,
        solo: true,
    })
}

/// Refuse une chaîne construite avec d'autres règles de difficulté ou de date (nœud mis à jour
/// après l'activation, ou autre `--asert-height`) : il minerait à l'écart des autres. En regtest,
/// où la hauteur se choisit à chaque démarrage, toute la chaîne est vérifiée.
fn check_asert_history(headers: &mut HeaderStore) -> Result<(), String> {
    use crate::pow::HeaderHistory;
    let first = match crate::params::chain().network {
        crate::params::Network::Regtest => 1,
        _ => match crate::params::asert_height() {
            Some(activation) => activation,
            None => return Ok(()),
        },
    };
    for h in first..=HeaderSink::height(headers) {
        let header = HeaderHistory::header_at(headers, h);
        let header = header.ok_or_else(|| format!("en-tête {h} illisible"))?;
        let algo = crate::consensus::algo(h, header.version);
        let bits = algo.map(|a| crate::consensus::required_bits_of(headers, h - 1, header.time, a));
        if !matches!(bits, Some(Ok((bits, ..))) if bits == header.bits)
            || header.time < crate::consensus::min_time(headers, h - 1)
        {
            return Err(format!(
                "le bloc {h} ne suit pas les règles actuelles (activation d'ASERT : {}) : ces \
                 données viennent d'autres règles, repartir d'un dossier neuf (garder wallet.json)",
                crate::params::asert_height().map_or("aucune".into(), |a| format!("bloc {a}"))
            ));
        }
    }
    Ok(())
}

/// Remet les en-têtes au niveau de l'UTXO après un arrêt brutal : en-têtes perdus (pas encore
/// écrits sur le disque) relus depuis les blocs, en-têtes en trop (bloc jamais connecté) retirés.
/// Les en-têtes en avance sont donc re-téléchargés si des pairs sont configurés.
fn reconcile_headers(
    headers: &mut HeaderStore,
    blocks: &mut BlockStore,
    utxo: &UtxoDb,
) -> Result<(), String> {
    let target = utxo.height();
    let have = HeaderSink::height(headers);
    if have > target {
        // `target` seulement : la suite vérifie que c'est bien la chaîne de l'UTXO.
        let keep = headers.hash_at(target).unwrap();
        if !HeaderSink::rewind_to(headers, &keep) {
            return Err(format!(
                "en-têtes incohérents avec l'UTXO (hauteur {target})"
            ));
        }
        eprintln!(
            "reprise : {} en-tête(s) non connecté(s) retiré(s)",
            have - target
        );
    }
    // Un en-tête écrit à moitié peut sembler relié au précédent : les derniers sont comparés aux
    // blocs, écrits sur le disque avant l'UTXO.
    let mut good = HeaderSink::height(headers);
    while good > 0 && headers.tip_hash() != utxo.tip() {
        let stored = blocks.get(good).ok().flatten();
        let hash = stored.and_then(|raw| Block::parse(&raw).ok().map(|b| b.header.hash()));
        if hash.is_none() || hash == headers.hash_at(good) {
            break; // même en-tête, ou bloc illisible : rien à lui reprocher
        }
        good -= 1;
    }
    if good < HeaderSink::height(headers) {
        let keep = headers.hash_at(good).unwrap();
        if !HeaderSink::rewind_to(headers, &keep) {
            return Err(format!(
                "headers.dat : retour à la hauteur {good} impossible"
            ));
        }
    }
    for h in good + 1..=target {
        let raw = blocks
            .get(h)
            .map_err(|e| format!("bloc {h} : {e}"))?
            .ok_or_else(|| format!("bloc {h} absent : impossible de reconstruire les en-têtes"))?;
        let b = Block::parse(&raw).map_err(|e| format!("bloc {h} illisible : {e}"))?;
        HeaderSink::push(headers, b.header, b.header.hash())?;
        eprintln!("reprise : en-tête {h} reconstruit depuis le bloc");
    }
    headers.flush().map_err(|e| format!("headers.dat : {e}"))?;
    if headers.tip_hash() != utxo.tip() {
        return Err("en-têtes incohérents avec l'UTXO (pointes différentes)".into());
    }
    Ok(())
}

/// Pairs sortants au plus.
pub const MAX_OUTBOUND: usize = 8;
/// Pairs entrants au plus par défaut.
pub const DEFAULT_MAX_INBOUND: usize = 32;

/// Ouvre une pool solo sur ce nœud.
pub fn start_pool(node: &Arc<Mutex<LocalNode>>, cfg: PoolConfig) -> Result<(), String> {
    let addr = cfg.listen_addr.clone();
    let source = Box::new(LocalTemplateSource::new(Arc::clone(node)));
    let state = Arc::new(Mutex::new(PoolState::new(cfg, source)));
    let stats = Arc::clone(&state.lock().unwrap().accounting);
    start_stratum(state).map_err(|e| format!("serveur stratum {addr} : {e}"))?;
    node.lock().unwrap().pool_stats = Some(stats);
    Ok(())
}

pub fn run(cfg: NodeConfig) -> Result<(), String> {
    run_with(cfg, |_| {})
}

/// Porte des commandes du nœud. Elles n'ont pas de mot de passe : jamais ouvertes aux autres machines.
fn rpc_listener(addr: &str) -> Result<TcpListener, String> {
    let failed = |e: std::io::Error| format!("RPC {addr} : {e}");
    let all: Vec<SocketAddr> = addr.to_socket_addrs().map_err(failed)?.collect();
    if all.is_empty() || !all.iter().all(|a| a.ip().is_loopback()) {
        return Err("--rpc-listen : 127.0.0.1:PORT attendu, ces commandes ne s'ouvrent pas aux autres machines".into());
    }
    TcpListener::bind(&all[..]).map_err(failed)
}

/// Comme `run` ; `ready` reçoit le nœud une fois ouvert, avant le réseau.
pub fn run_with(cfg: NodeConfig, ready: impl FnOnce(&Arc<Mutex<LocalNode>>)) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    let zmq = cfg
        .zmq_hashblock
        .map(|addr| {
            crate::zmq::Publisher::start(addr)
                .map_err(|e| format!("ZeroMQ : impossible d'écouter sur tcp://{addr} : {e}"))
        })
        .transpose()?;
    let rpc = rpc_listener(&cfg.rpc_listen)?;
    let mut opened = open_node(&cfg.data_dir)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        opened.zmq = zmq;
    }
    opened.solo =
        cfg.peers.is_empty() && cfg.seeds.is_empty() && cfg.listen.is_none() && cfg.relay.is_none();
    if let Some((height, hash)) = cfg.trusted_block {
        let LocalNode { finality, tree, .. } = &mut opened;
        finality.trust(tree, height, hash)?;
    }
    if opened.solo {
        eprintln!("mode solo : ni pair ni écoute configurés, le nœud mine seul");
    }
    eprintln!(
        "reprise : {} en-têtes, UTXO à la hauteur {}",
        HeaderSink::height(&opened.headers),
        opened.utxo.height()
    );
    set_headers_height(HeaderSink::height(&opened.headers));
    set_utxo_height(opened.utxo.height());
    let solo = opened.solo;
    let node = Arc::new(Mutex::new(opened));

    let rpc_node = Arc::clone(&node);
    if crate::params::max_split().is_some() {
        match crate::rpcauth::create(&cfg.data_dir) {
            Ok(p) => node.lock().unwrap().rpc_password = Some(p),
            Err(e) => eprintln!("ATTENTION : choix manuel de chaîne impossible : {e}"),
        }
    }
    std::thread::spawn(move || serve_rpc(rpc, rpc_node));
    eprintln!("RPC à l'écoute sur {}", cfg.rpc_listen);

    if let Some(pool_cfg) = cfg.stratum {
        if let Err(e) = start_pool(&node, pool_cfg) {
            eprintln!("{e}");
        }
    }
    if let Some(cpu) = cfg.cpu_stratum {
        let addr = cpu.listen_addr.clone();
        if let Err(e) = crate::cpu_pool::start(&node, cpu) {
            eprintln!("minage par processeur {addr} : {e}");
        }
    }
    ready(&node);

    let _net = if solo {
        None
    } else {
        let handle = crate::net::start(
            crate::net::NetConfig {
                listen: cfg.listen,
                relay: cfg.relay,
                only_peers: cfg.only_peers,
                peers: cfg.peers,
                seeds: cfg.seeds,
                max_inbound: cfg.max_inbound,
                max_outbound: MAX_OUTBOUND,
                data_dir: cfg.data_dir.clone(),
                timeouts: crate::peerlogic::Timeouts::default(),
            },
            Arc::clone(&node),
        )
        .map_err(|e| format!("réseau : {e}"))?;
        if let Some(a) = handle.local_addr() {
            eprintln!("P2P à l'écoute sur {a}");
        }
        if let Some(a) = handle.relay_addr() {
            eprintln!("relais attendu sur {a}");
        }
        Some(handle)
    };

    loop {
        if solo {
            // Personne à qui annoncer les blocs minés ici.
            node.lock().unwrap().pending_relay.clear();
        }
        std::thread::sleep(Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params;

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

    use crate::block::encode_bip34_height;
    use crate::mining::{dispatch_rpc, to_hex, TemplateSource};
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
    use serde_json::json;

    const PAYOUT: [u8; 1] = [0x51]; // OP_TRUE : dépensable sans signature, pour les tests

    fn coinbase(height: u32, value: i64, extra: u8) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: [encode_bip34_height(height), vec![extra]].concat(),
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: PAYOUT.to_vec(),
            }],
            witnesses: vec![],
            lock_time: 0,
        }
    }

    /// Construit et mine (CPU, regtest) un bloc sur le template courant.
    fn mine_block(src: &mut LocalTemplateSource, extra: u8) -> Block {
        let tpl = src.get_block_template().unwrap();
        let mut txs = vec![coinbase(tpl.height, tpl.coinbasevalue, extra)];
        txs.extend(tpl.transactions.iter().map(|t| t.tx.clone()));
        let mut b = Block {
            header: crate::header::BlockHeader {
                version: tpl.version,
                prev_block: tpl.previousblockhash,
                merkle_root: [0; 32],
                time: tpl.curtime,
                bits: tpl.bits,
                nonce: 0,
            },
            txs,
        };
        b.header.merkle_root = b.compute_merkle_root().0;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        b
    }

    fn source(dir: &std::path::Path) -> (Arc<Mutex<LocalNode>>, LocalTemplateSource) {
        let node = Arc::new(Mutex::new(open_node(dir).unwrap()));
        let src = LocalTemplateSource::new(Arc::clone(&node));
        (node, src)
    }

    #[test]
    fn solo_node_serves_template_without_peers() {
        let dir = temp_dir("solo");
        let (node, mut src) = source(&dir);
        let info = dispatch_rpc("getblockchaininfo", &json!([]), &node).unwrap();
        assert_eq!(info["initialblockdownload"], false);
        assert_eq!(info["chain"], "regtest");
        let tpl = src.get_block_template().unwrap();
        assert_eq!(tpl.height, 1);
        assert_eq!(tpl.bits, params::chain().start_bits);
        assert_eq!(tpl.version, 0x2000_0000);
        assert_eq!(tpl.coinbasevalue, 50 * params::COIN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_built_with_other_difficulty_rules_is_refused() {
        use crate::chainstate::{add_block, testutil::block_after};
        let dir = temp_dir("otherrules");
        {
            let mut n = open_node(&dir).unwrap();
            let mut tip = n.tree.active_tip();
            for _ in 0..130 {
                let b = block_after(&n, &tip, vec![], 1, 30);
                tip = b.header.hash();
                add_block(&mut n, b).unwrap();
            }
        }
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(100)));
        let err = open_node(&dir).err().expect("données refusées");
        assert!(err.contains("bloc 101"), "{err}");
        // Une activation encore à venir ne gêne pas.
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(131)));
        assert!(open_node(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_node_crosses_the_minimum_difficulty_height_and_reopens() {
        use crate::chainstate::{add_block, testutil::block_after};
        let dir = temp_dir("hard");
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(100)));
        params::TEST_HARD.with(|c| c.set(Some((110, 0x2000_ffff))));
        {
            let mut n = open_node(&dir).unwrap();
            let mut tip = n.tree.active_tip();
            for h in 1..=115 {
                let b = block_after(&n, &tip, vec![], 1, 600);
                assert_eq!(b.header.bits == 0x2000_ffff, h >= 110, "bloc {h}");
                let paid: i64 = b.txs[0].outputs.iter().map(|o| o.value).sum();
                assert_eq!(
                    paid,
                    if h < 110 { 50 } else { 25 } * params::COIN,
                    "bloc {h}"
                );
                tip = b.header.hash();
                add_block(&mut n, b).unwrap();
            }
            assert_eq!(n.utxo.height(), 115);
            // Un bloc qui prend encore 50 pièces est refusé.
            let mut b = block_after(&n, &tip, vec![], 1, 600);
            b.txs[0].outputs[0].value = 50 * params::COIN;
            b.header.merkle_root = b.compute_merkle_root().0;
            while !b.header.check_pow() {
                b.header.nonce += 1;
            }
            assert!(add_block(&mut n, b).is_err());
            assert_eq!(n.utxo.height(), 115);
        }
        assert!(open_node(&dir).is_ok());
        // Les mêmes données sous les anciennes règles sont refusées.
        params::TEST_HARD.with(|c| c.set(None));
        let err = open_node(&dir).err().expect("données refusées");
        assert!(err.contains("bloc 110"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_check_covers_dates_and_every_height() {
        use crate::chainstate::{add_block, testutil::block_after};
        let dir = temp_dir("r2hist");
        {
            let mut n = open_node(&dir).unwrap();
            let mut tip = n.tree.active_tip();
            for i in 0..30 {
                let b = block_after(&n, &tip, vec![], 1, 60);
                let mut b = b;
                if i == 29 {
                    b.header.time -= 120;
                    while !b.header.check_pow() {
                        b.header.nonce += 1;
                    }
                }
                tip = b.header.hash();
                add_block(&mut n, b).unwrap();
            }
        }
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(30)));
        let r = open_node(&dir).err();
        let _ = std::fs::remove_dir_all(&dir);
        // Chaîne construite avec ASERT dès le bloc 5, rouverte sans, puis avec une autre hauteur.
        let dir = temp_dir("r2hist2");
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(5)));
        {
            let mut n = open_node(&dir).unwrap();
            let mut tip = n.tree.active_tip();
            for _ in 0..200 {
                let b = block_after(&n, &tip, vec![], 1, 30);
                tip = b.header.hash();
                add_block(&mut n, b).unwrap();
            }
        }
        params::TEST_ASERT_HEIGHT.with(|c| c.set(None));
        let r2 = open_node(&dir).err();
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(300)));
        let r3 = open_node(&dir).err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            r.is_some() && r2.is_some() && r3.is_some(),
            "{r:?} {r2:?} {r3:?}"
        );
    }

    #[test]
    fn no_template_while_its_block_would_be_refused() {
        use crate::chainstate::{add_block, testutil::block_after};
        let dir = temp_dir("r2future");
        let (node, mut src) = source(&dir);
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(3)));
        {
            let mut n = node.lock().unwrap();
            n.solo = true;
            let now = crate::consensus::now();
            let tip = n.tree.active_tip();
            let gt = n.tree.get(&tip).unwrap().time;
            let b = block_after(&n, &tip, vec![], 1, now - 60 - gt);
            let tip = b.header.hash();
            add_block(&mut n, b).unwrap();
            let b = block_after(&n, &tip, vec![], 1, 60 + 590); // dernier bloc avant ASERT
            add_block(&mut n, b).unwrap();
        }
        let tpl = src.get_block_template();
        let _ = std::fs::remove_dir_all(&dir);
        let err = tpl.err().expect("aucun travail");
        assert!(err.contains("horloge"), "{err}");
    }

    #[test]
    fn late_template_uses_the_rescue_and_its_block_is_accepted() {
        use crate::chainstate::{add_block, testutil::block_after};
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(5)));
        let dir = temp_dir("asert");
        let (node, mut src) = source(&dir);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as u32;
        {
            // 150 blocs trop rapides : ASERT durcit. Le dernier date de 25 minutes.
            let mut n = node.lock().unwrap();
            n.solo = true;
            let mut tip = n.tree.active_tip();
            let old = now - 1500 - 150 - n.tree.get(&tip).unwrap().time;
            for i in 0..150 {
                let dt = if i == 0 { old } else { 1 };
                let b = block_after(&n, &tip, vec![], 1, dt);
                tip = b.header.hash();
                add_block(&mut n, b).unwrap();
            }
        }
        let tpl = src.get_block_template().unwrap();
        let mut n = node.lock().unwrap();
        let prev = crate::pow::HeaderHistory::header_at(&mut n.headers, 150).unwrap();
        let base = crate::consensus::required_bits(&mut n.headers, 150, prev.time + 60);
        drop(n);
        assert_ne!(tpl.bits, base, "la cible doit être plus facile");
        assert_eq!(
            (tpl.mintime, tpl.maxtime),
            (prev.time + 1201, prev.time + 1799)
        );
        let good = mine_block(&mut src, 1);
        // Le même bloc daté d'avant le palier est refusé.
        let mut early = good.clone();
        early.header.time = tpl.mintime - 1;
        while !early.header.check_pow() {
            early.header.nonce += 1;
        }
        let err = src.submit_block(&early).unwrap_err();
        assert!(err.contains("bad-diffbits"), "{err}");
        src.submit_block(&good).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_waits_for_best_known_chain() {
        // Un pair a montré un en-tête de plus de travail dont le bloc n'est pas encore là :
        // pas de template (on minerait sur une pointe dépassée), quel que soit le mode.
        let dir = temp_dir("ibdguard");
        let (node, mut src) = source(&dir);
        {
            let mut n = node.lock().unwrap();
            n.solo = true;
            let tip = n.tree.active_tip();
            let b = crate::chainstate::testutil::block_on(&n, &tip, vec![], 9);
            n.tree
                .accept_header(b.header, crate::consensus::now())
                .unwrap();
        }
        let err = src.get_block_template().unwrap_err();
        assert!(err.contains("synchronisation"), "{err}");
        let info = dispatch_rpc("getblockchaininfo", &json!([]), &node).unwrap();
        assert_eq!(info["initialblockdownload"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_served_again_when_sync_stalls() {
        // Le bloc annoncé n'arrive jamais : après SYNC_STALL sans progrès, on mine à nouveau.
        let dir = temp_dir("ibdstall");
        let (node, mut src) = source(&dir);
        {
            let mut n = node.lock().unwrap();
            let mut tip = n.tree.active_tip();
            for _ in 0..3 {
                let b = crate::chainstate::testutil::block_on(&n, &tip, vec![], 9);
                tip = b.header.hash();
                n.tree
                    .accept_header(b.header, crate::consensus::now())
                    .unwrap();
            }
        }
        assert!(src.get_block_template().is_err());
        {
            let mut n = node.lock().unwrap();
            let w = n.sync_watch.as_mut().unwrap();
            w.1 -= crate::mining::SYNC_STALL + Duration::from_secs(1);
        }
        assert_eq!(src.get_block_template().unwrap().height, 1);
        let b = mine_block(&mut src, 0);
        src.submit_block(&b).unwrap();
        // Ni un bloc miné ici ni un en-tête retenu de plus ne relancent l'attente.
        assert_eq!(src.get_block_template().unwrap().height, 2);
        {
            let mut n = node.lock().unwrap();
            let tip = n.tree.best_tip();
            let b = crate::chainstate::testutil::block_on(&n, &tip, vec![], 9);
            n.tree
                .accept_header(b.header, crate::consensus::now())
                .unwrap();
        }
        assert_eq!(src.get_block_template().unwrap().height, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tracking_rpcs_without_network() {
        let dir = temp_dir("trackrpc");
        let (node, mut src) = source(&dir);
        let b = mine_block(&mut src, 0);
        src.submit_block(&b).unwrap();
        assert_eq!(
            dispatch_rpc("getbestblockhash", &json!([]), &node).unwrap(),
            json!(crate::header::internal_to_hex(&b.header.hash()))
        );
        assert_eq!(
            dispatch_rpc("getconnectioncount", &json!([]), &node).unwrap(),
            json!(0)
        );
        assert_eq!(
            dispatch_rpc("getpeerinfo", &json!([]), &node).unwrap(),
            json!([])
        );
        assert_eq!(
            dispatch_rpc("getzmqnotifications", &json!([]), &node).unwrap(),
            json!([])
        );
        node.lock().unwrap().started -= std::time::Duration::from_secs(90);
        let uptime = dispatch_rpc("uptime", &json!([]), &node).unwrap();
        assert!((90..100).contains(&uptime.as_u64().unwrap()), "{uptime}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generate_mines_to_address() {
        let dir = temp_dir("generate");
        let (node, _src) = source(&dir);
        let addr = crate::address::p2wpkh_address(&[3; 20]);
        let hashes = dispatch_rpc("generate", &json!([3, addr]), &node).unwrap();
        assert_eq!(hashes.as_array().unwrap().len(), 3);
        let mut n = node.lock().unwrap();
        assert_eq!(n.utxo.height(), 3);
        assert_eq!(
            hashes[2],
            json!(crate::header::internal_to_hex(&n.utxo.tip()))
        );
        let coins = n
            .utxo
            .scan_script(&crate::address::p2wpkh_script(&[3; 20]))
            .unwrap();
        assert_eq!(coins.len(), 3);
        drop(n);
        assert!(dispatch_rpc("generate", &json!([1, "pas-une-adresse"]), &node).is_err());
        assert!(dispatch_rpc("generate", &json!([1001, addr]), &node).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generate_refused_on_main_network() {
        let err = crate::mining::generate_allowed(params::Network::Main).unwrap_err();
        assert!(err.contains("regtest"), "{err}");
        assert!(crate::mining::generate_allowed(params::Network::Regtest).is_ok());
    }

    #[test]
    fn mined_block_extends_chain() {
        let dir = temp_dir("extend");
        let (node, mut src) = source(&dir);
        let b = mine_block(&mut src, 0);
        src.submit_block(&b).unwrap();
        let mut n = node.lock().unwrap();
        assert_eq!(n.utxo.height(), 1);
        assert_eq!(n.utxo.tip(), b.header.hash());
        let coins = n.utxo.scan_script(&PAYOUT).unwrap();
        assert_eq!(coins.len(), 1);
        assert_eq!(coins[0].1.value, 50 * params::COIN);
        assert!(coins[0].1.coinbase);
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_keeps_tip() {
        let dir = temp_dir("restart");
        let tip = {
            let (node, mut src) = source(&dir);
            for i in 0..5 {
                let b = mine_block(&mut src, i);
                src.submit_block(&b).unwrap();
            }
            let n = node.lock().unwrap();
            n.utxo.tip()
        };
        let (node, mut src) = source(&dir);
        {
            let n = node.lock().unwrap();
            assert_eq!(n.utxo.height(), 5);
            assert_eq!(HeaderSink::height(&n.headers), 5);
            assert_eq!(n.utxo.tip(), tip);
        }
        let tpl = src.get_block_template().unwrap();
        assert_eq!(tpl.height, 6);
        assert_eq!(tpl.previousblockhash, tip);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_after_lost_headers_recovers() {
        // Coupure de courant : le dernier en-tête n'a pas atteint le disque, l'UTXO si.
        let dir = temp_dir("lostheaders");
        {
            let (_node, mut src) = source(&dir);
            for i in 0..3 {
                let b = mine_block(&mut src, i);
                src.submit_block(&b).unwrap();
            }
        }
        let path = dir.join("headers.dat");
        let len = std::fs::metadata(&path).unwrap().len();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(len - 80).unwrap();
        drop(f);
        let (node, mut src) = source(&dir);
        assert_eq!(HeaderSink::height(&node.lock().unwrap().headers), 3);
        assert_eq!(src.get_block_template().unwrap().height, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_after_unconnected_header_recovers() {
        // Arrêt brutal entre l'écriture de l'en-tête et celle de l'UTXO.
        let dir = temp_dir("extraheader");
        {
            let (node, mut src) = source(&dir);
            let b = mine_block(&mut src, 0);
            src.submit_block(&b).unwrap();
            let extra = mine_block(&mut src, 1);
            let mut n = node.lock().unwrap();
            HeaderSink::push(&mut n.headers, extra.header, extra.header.hash()).unwrap();
        }
        let (node, mut src) = source(&dir);
        assert_eq!(HeaderSink::height(&node.lock().unwrap().headers), 1);
        assert_eq!(src.get_block_template().unwrap().height, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_block_rejected() {
        let dir = temp_dir("stale");
        let (node, mut src) = source(&dir);
        let first = mine_block(&mut src, 1);
        let second = mine_block(&mut src, 2);
        src.submit_block(&first).unwrap();
        let err = src.submit_block(&second).unwrap_err();
        assert!(err.contains("prev_block"), "{err}");
        assert_eq!(node.lock().unwrap().utxo.height(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_network_datadir() {
        let dir = temp_dir("network");
        drop(open_node(&dir).unwrap());
        assert_eq!(
            std::fs::read_to_string(dir.join("network")).unwrap().trim(),
            "regtest"
        );
        std::fs::write(dir.join("network"), "main\n").unwrap();
        let err = open_node(&dir).err().unwrap();
        assert!(
            err.contains("dossier de données d'un autre réseau"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_are_never_opened_to_other_machines() {
        for bad in ["0.0.0.0:0", "[::]:0", "192.0.2.1:0", ""] {
            assert!(rpc_listener(bad).is_err(), "{bad}");
        }
        assert!(rpc_listener("127.0.0.1:0").is_ok());
    }

    #[test]
    fn listunspent_marks_immature_coinbase() {
        let dir = temp_dir("listunspent");
        let (node, mut src) = source(&dir);
        let list = |node: &Arc<Mutex<LocalNode>>| {
            dispatch_rpc("listunspent", &json!([[to_hex(&PAYOUT)]]), node).unwrap()
        };
        let b = mine_block(&mut src, 0);
        src.submit_block(&b).unwrap();
        let l = list(&node);
        assert_eq!(l.as_array().unwrap().len(), 1);
        assert_eq!(l[0]["confirmations"], 1);
        assert_eq!(l[0]["coinbase"], true);
        assert_eq!(l[0]["spendable"], false);
        assert_eq!(l[0]["value"], 50 * params::COIN);
        for i in 0..100u32 {
            let b = mine_block(&mut src, (i % 250) as u8 + 1);
            src.submit_block(&b).unwrap();
        }
        let l = list(&node);
        let first = l
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["height"] == 1)
            .unwrap();
        assert_eq!(first["confirmations"], 101);
        assert_eq!(first["spendable"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sendrawtransaction_enters_mempool_and_next_block() {
        let dir = temp_dir("sendraw");
        let (node, mut src) = source(&dir);
        let first = mine_block(&mut src, 0);
        src.submit_block(&first).unwrap();
        let spend = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: first.txs[0].txid(),
                    vout: 0,
                },
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: 49 * params::COIN,
                script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let raw = json!([to_hex(&spend.serialize(true))]);
        // Coinbase pas encore mûre : refusée, rien n'entre dans le mempool.
        assert!(dispatch_rpc("sendrawtransaction", &raw, &node).is_err());
        for i in 0..99u32 {
            let b = mine_block(&mut src, (i % 250) as u8 + 1);
            src.submit_block(&b).unwrap();
        }
        let txid = dispatch_rpc("sendrawtransaction", &raw, &node).unwrap();
        assert_eq!(txid, json!(crate::header::internal_to_hex(&spend.txid())));
        let b = mine_block(&mut src, 0);
        assert_eq!(b.txs.len(), 2);
        src.submit_block(&b).unwrap();
        let mut n = node.lock().unwrap();
        assert_eq!(
            n.utxo
                .scan_script(&crate::address::p2wpkh_script(&[5; 20]))
                .unwrap()
                .len(),
            1
        );
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listunspent_limits_scripts() {
        let dir = temp_dir("lulimit");
        let (node, _src) = source(&dir);
        let many: Vec<String> = (0..101u8).map(|i| to_hex(&[0x51, i])).collect();
        assert!(dispatch_rpc("listunspent", &json!([many]), &node).is_err());
        let ok: Vec<String> = (0..100u8).map(|i| to_hex(&[0x51, i])).collect();
        assert!(dispatch_rpc("listunspent", &json!([ok]), &node).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_rejects_browser_requests() {
        let dir = temp_dir("rpcorigin");
        let (node, _src) = source(&dir);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            crate::mining::handle_rpc_conn(s, node)
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        use std::io::{Read, Write};
        let body = r#"{"id":1,"method":"getblockcount","params":[]}"#;
        write!(
            c,
            "POST / HTTP/1.1\r\nOrigin: http://exemple.test\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut resp = String::new();
        let _ = c.read_to_string(&mut resp);
        let _ = t.join();
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_rejects_oversized_body() {
        let dir = temp_dir("rpcsize");
        let (node, _src) = source(&dir);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            crate::mining::handle_rpc_conn(s, node)
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        use std::io::{Read, Write};
        c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 999999999999\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        let _ = c.read_to_string(&mut resp);
        assert!(t.join().unwrap().is_err() || resp.contains("413"), "{resp}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_block_does_not_prevent_starting() {
        let dir = temp_dir("badblock");
        let mut n = open_node(&dir).unwrap();
        let g = crate::chainstate::testutil::g();
        let tip = *crate::chainstate::testutil::grow(&mut n, g, 4, 1)
            .last()
            .unwrap();
        drop(n);
        let file = std::fs::read_dir(dir.join("blocks"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "dat"))
            .unwrap();
        let len = std::fs::metadata(&file).unwrap().len();
        let f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_len(len - 20).unwrap();
        drop(f);
        let n = open_node(&dir).unwrap();
        assert_eq!(n.headers.tip_hash(), tip);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn half_written_header_is_rebuilt() {
        // Arrêt brutal : le début d'un en-tête est écrit, le reste est à zéro. Il a l'air
        // relié à la chaîne, mais ce n'est plus le bon. Il peut être suivi de rien d'autre.
        for (lost, name) in [(0u64, "half0"), (3, "half3")] {
            let dir = crate::chainstate::testutil::temp_dir(name);
            let mut n = open_node(&dir).unwrap();
            let tip =
                *crate::chainstate::testutil::grow(&mut n, crate::chainstate::testutil::g(), 8, 1)
                    .last()
                    .unwrap();
            drop(n);
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(dir.join("headers.dat"))
                .unwrap();
            let end = 8 + 80 * (8 - lost);
            f.set_len(end - 30).unwrap();
            f.set_len(end).unwrap();
            drop(f);
            let n = open_node(&dir).unwrap();
            assert_eq!(n.headers.tip_hash(), tip);
            assert_eq!(n.tree.active_tip(), tip);
            let _ = std::fs::remove_dir_all(&dir);
        }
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
