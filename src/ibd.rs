//! Téléchargement initial des blocs (IBD) : récupère les blocs de la chaîne d'en-têtes,
//! les range sur disque et les connecte à l'ensemble UTXO, avec reprise.
//!
//! On s'arrête `SAFETY_MARGIN` blocs sous la pointe : les données d'annulation ne sont pas
//! encore conservées sur disque, donc une réorg de la zone connectée n'est pas gérée.

use crate::block::Block;
use crate::fetch::fetch_blocks_raw;
use crate::header::{internal_to_hex, Hash256};
use crate::peer::{Peer, PeerErrorKind};
use crate::pow::HeaderHistory;
use crate::store::{BlockStore, HeaderStore, UndoStore};
use crate::sync::HeaderSink;
use crate::utxo::UtxoSet;
use crate::utxo_db::UtxoDb;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};

/// Événements de pair pour le suivi de santé (PeerManager).
#[derive(Debug, Clone, Copy)]
pub enum PeerEvent {
    /// Pair connecté avec succès (handshake OK).
    Connected,
    /// Échec de connexion (timeout, refus, etc.).
    ConnectionFailed,
    /// Erreur de protocole/validation (bloc invalide, checksum, etc.).
    ProtocolError,
    /// Travail (fenêtre de blocs) terminé avec succès.
    JobCompleted,
    /// Travail échoué (blocs invalides, erreur fetch).
    JobFailed,
}

/// Blocs laissés non connectés sous la pointe des en-têtes.
pub const SAFETY_MARGIN: u32 = 10;
/// Blocs demandés par `getdata` et traités par fenêtre.
const WINDOW: u32 = 64;
/// Instantané UTXO (flush) tous les N blocs connectés.
const FLUSH_EVERY: u32 = 10_000;

#[derive(Debug)]
pub enum IbdError {
    /// Problème de réseau ou de stockage : on peut réessayer avec un autre pair.
    Retry(String),
    /// Bloc ou état invalide : inutile d'essayer un autre pair.
    Fatal(String),
}

impl fmt::Display for IbdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IbdError::Retry(m) | IbdError::Fatal(m) => write!(f, "{m}"),
        }
    }
}

fn retry<E: fmt::Display>(e: E) -> IbdError {
    IbdError::Retry(e.to_string())
}

/// Bloc déjà stocké à la hauteur `h`, à condition qu'il corresponde bien à la chaîne d'en-têtes.
fn stored_block(blocks: &mut BlockStore, h: u32, expected: &Hash256) -> Option<Block> {
    let raw = blocks.get(h).ok()??;
    let b = Block::parse(&raw).ok()?;
    (b.header.hash() == *expected).then_some(b)
}

pub fn run(
    peer: &mut Peer,
    headers: &HeaderStore,
    blocks: &mut BlockStore,
    utxo: &mut UtxoSet,
    utxo_path: &Path,
    mut progress: impl FnMut(u32, &UtxoSet),
) -> Result<u32, IbdError> {
    let expected_tip = headers.hash_at(utxo.height());
    if expected_tip != Some(utxo.tip()) {
        return Err(IbdError::Fatal(format!(
            "l'état UTXO (hauteur {}, {}) ne correspond plus à la chaîne d'en-têtes : \
             réorg profonde ou fichiers incohérents, supprimez utxo.dat et blocks/ pour repartir",
            utxo.height(),
            internal_to_hex(&utxo.tip())
        )));
    }

    let target = HeaderSink::height(headers).saturating_sub(SAFETY_MARGIN);
    let mut since_snapshot = 0u32;

    while utxo.height() < target {
        let first = utxo.height() + 1;
        let last = (first + WINDOW - 1).min(target);
        let heights: Vec<u32> = (first..=last).collect();
        let hashes: Vec<Hash256> = heights
            .iter()
            .map(|h| headers.hash_at(*h).expect("hauteur <= pointe"))
            .collect();

        // Ce qu'on a déjà sur disque, le reste est demandé au pair.
        let mut window: Vec<Option<Block>> = heights
            .iter()
            .zip(&hashes)
            .map(|(h, hash)| stored_block(blocks, *h, hash))
            .collect();
        let missing: Vec<usize> = (0..window.len()).filter(|i| window[*i].is_none()).collect();
        if !missing.is_empty() {
            let want: Vec<Hash256> = missing.iter().map(|i| hashes[*i]).collect();
            let got = fetch_blocks_raw(peer, &want, WINDOW as usize).map_err(retry)?;
            for (i, (block, raw)) in missing.iter().zip(got) {
                // Un bloc dont la forme est fausse vient d'un mauvais pair : on ne le range pas.
                block
                    .check_basic()
                    .map_err(|e| IbdError::Retry(format!("bloc {} : {e}", heights[*i])))?;
                blocks.put(heights[*i], &raw).map_err(retry)?;
                window[*i] = Some(block);
            }
        }

        for (h, block) in heights.iter().zip(window) {
            let block = block.expect("fenêtre complète");
            utxo.connect_block(&block, *h)
                .map_err(|e| IbdError::Fatal(format!("bloc {h} : {e}")))?;
            since_snapshot += 1;
        }
        progress(utxo.height(), utxo);

        if since_snapshot >= 20_000 {
            blocks.sync().map_err(retry)?;
            utxo.save(utxo_path).map_err(retry)?;
            since_snapshot = 0;
        }
    }

    blocks.sync().map_err(retry)?;
    utxo.save(utxo_path).map_err(retry)?;
    Ok(utxo.height())
}

/// IBD complet avec base `redb` (`UtxoDb`) et `UndoStore` : pas de marge de sécurité
/// nécessaire, les réorganisations sont gérées en déconnectant jusqu'à l'ancêtre commun.
pub fn run_db(
    peer: &mut Peer,
    headers: &HeaderStore,
    blocks: &mut BlockStore,
    undos: &mut UndoStore,
    utxo: &mut UtxoDb,
    mut progress: impl FnMut(u32, usize),
) -> Result<u32, IbdError> {
    // Si la pointe UTXO diverge des en-têtes (réorg), on déconnecte jusqu'à l'ancêtre commun.
    if utxo.height() > HeaderSink::height(headers) {
        utxo.reorg_to(HeaderSink::height(headers), blocks, undos)
            .map_err(IbdError::Fatal)?;
    }
    while headers.hash_at(utxo.height()) != Some(utxo.tip()) {
        if utxo.height() == 0 {
            return Err(IbdError::Fatal("divergence au bloc genesis".into()));
        }
        let next_h = utxo.height() - 1;
        utxo.reorg_to(next_h, blocks, undos)
            .map_err(IbdError::Fatal)?;
    }

    let target = HeaderSink::height(headers);
    let mut since_flush = 0u32;

    while utxo.height() < target {
        let first = utxo.height() + 1;
        let last = (first + WINDOW - 1).min(target);
        let heights: Vec<u32> = (first..=last).collect();
        let hashes: Vec<Hash256> = heights
            .iter()
            .map(|h| headers.hash_at(*h).expect("hauteur <= pointe"))
            .collect();

        let mut window: Vec<Option<Block>> = heights
            .iter()
            .zip(&hashes)
            .map(|(h, hash)| stored_block(blocks, *h, hash))
            .collect();
        let missing: Vec<usize> = (0..window.len()).filter(|i| window[*i].is_none()).collect();
        if !missing.is_empty() {
            let want: Vec<Hash256> = missing.iter().map(|i| hashes[*i]).collect();
            let got = fetch_blocks_raw(peer, &want, WINDOW as usize).map_err(retry)?;
            for (i, (block, raw)) in missing.iter().zip(got) {
                let h = heights[*i];
                block
                    .check_basic()
                    .map_err(|e| IbdError::Retry(format!("bloc {h} : {e}")))?;
                blocks.put(h, &raw).map_err(retry)?;
                window[*i] = Some(block);
            }
        }

        for (h, block) in heights.iter().zip(window) {
            let block = block.expect("fenêtre complète");
            let undo = utxo
                .connect_block(&block, *h)
                .map_err(|e| IbdError::Fatal(format!("bloc {h} : {e}")))?;
            undos.put_undo(*h, &undo).map_err(retry)?;
            since_flush += 1;
        }
        progress(utxo.height(), utxo.dirty_len());

        if since_flush >= FLUSH_EVERY || utxo.dirty_len() >= 100_000 {
            blocks.sync().map_err(retry)?;
            undos.sync().map_err(retry)?;
            utxo.flush().map_err(retry)?;
            since_flush = 0;
        }
    }

    blocks.sync().map_err(retry)?;
    undos.sync().map_err(retry)?;
    utxo.flush().map_err(retry)?;
    Ok(utxo.height())
}

/// IBD parallèle multi-pairs sur les en-têtes déjà validés :
/// - plusieurs threads téléchargent des fenêtres de `WINDOW` blocs en parallèle,
/// - le thread principal réordonne par hauteur, stocke (`BlockStore`/`UndoStore`)
///   et connecte séquentiellement à `UtxoDb`.
///
/// `on_peer_event` est appelé pour chaque événement de pair (succès/échec) depuis le thread principal.
/// Permet au caller (ex: PeerManager) de mettre à jour la santé des pairs.
/// Le `PeerErrorKind` permet de classifier l'erreur pour le backoff approprié.
pub fn run_parallel(
    peers: &[SocketAddr],
    headers: &mut HeaderStore,
    blocks: &mut BlockStore,
    undos: &mut UndoStore,
    utxo: &mut UtxoDb,
    mut progress: impl FnMut(u32, usize),
    mut on_peer_event: impl FnMut(SocketAddr, PeerEvent, PeerErrorKind) + Send,
) -> Result<u32, IbdError> {
    if peers.is_empty() {
        return Err(IbdError::Retry(
            "aucun pair fourni pour IBD parallèle".into(),
        ));
    }
    if utxo.height() > HeaderSink::height(headers) {
        utxo.reorg_to(HeaderSink::height(headers), blocks, undos)
            .map_err(IbdError::Fatal)?;
    }
    while headers.hash_at(utxo.height()) != Some(utxo.tip()) {
        if utxo.height() == 0 {
            return Err(IbdError::Fatal("divergence au bloc genesis".into()));
        }
        utxo.reorg_to(utxo.height() - 1, blocks, undos)
            .map_err(IbdError::Fatal)?;
    }

    let target = HeaderSink::height(headers);
    let mut next_connect = utxo.height() + 1;
    if next_connect > target {
        return Ok(utxo.height());
    }

    // File de lots (hauteurs + hashes) pour les blocs absents de BlockStore.
    let mut queue: VecDeque<Vec<(u32, Hash256)>> = VecDeque::new();
    let mut ready: BTreeMap<u32, (Block, Option<Vec<u8>>)> = BTreeMap::new();
    let mut batch = Vec::with_capacity(WINDOW as usize);
    for h in next_connect..=target {
        let hash = headers.hash_at(h).expect("hauteur <= pointe");
        if let Some(b) = stored_block(blocks, h, &hash) {
            ready.insert(h, (b, None));
        } else {
            batch.push((h, hash));
            if batch.len() == WINDOW as usize {
                queue.push_back(std::mem::take(&mut batch));
            }
        }
    }
    if !batch.is_empty() {
        queue.push_back(batch);
    }

    /// Message envoyé par les workers au thread principal.
    struct WorkerMsg {
        peer_addr: SocketAddr,
        result: Result<Vec<(u32, Block, Vec<u8>)>, (Vec<(u32, Hash256)>, String)>,
        event: PeerEvent,
        error_kind: PeerErrorKind,
    }

    let queue = Arc::new(Mutex::new(queue));
    let (tx, rx) = mpsc::channel::<WorkerMsg>();
    let max_workers = peers.len().min(8);

    std::thread::scope(|s| {
        let mut uniq: Vec<SocketAddr> = Vec::new();
        for a in peers {
            if !uniq.contains(a) {
                uniq.push(*a);
            }
        }
        let cands = Arc::new(Mutex::new(
            uniq.into_iter().collect::<VecDeque<SocketAddr>>(),
        ));
        let connected = Arc::new(std::sync::atomic::AtomicU32::new(next_connect));
        for _ in 0..max_workers {
            let queue = Arc::clone(&queue);
            let cands = Arc::clone(&cands);
            let connected_w = Arc::clone(&connected);
            let tx = tx.clone();
            s.spawn(move || {
                'peer: loop {
                    let addr = match cands.lock().unwrap().pop_front() {
                        Some(a) => a,
                        None => break,
                    };
                    let mut peer = match Peer::connect(addr) {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("  IBD {addr} : connexion impossible : {e}");
                            let _ = tx.send(WorkerMsg {
                                peer_addr: addr,
                                result: Err((vec![], e.to_string())),
                                event: PeerEvent::ConnectionFailed,
                                error_kind: PeerErrorKind::Transient,
                            });
                            continue;
                        }
                    };
                    if !peer.serves_blocks() {
                        eprintln!(
                            "  IBD {addr} : ignoré, {} sans NODE_NETWORK (services {:#x})",
                            peer.user_agent, peer.services
                        );
                        let _ = tx.send(WorkerMsg {
                            peer_addr: addr,
                            result: Err((vec![], "pas NODE_NETWORK".into())),
                            event: PeerEvent::ProtocolError,
                            error_kind: PeerErrorKind::Protocol,
                        });
                        continue;
                    }
                    eprintln!("  IBD {addr} : pair d'archive {}", peer.user_agent);
                    let _ = tx.send(WorkerMsg {
                        peer_addr: addr,
                        result: Err((vec![], String::new())),
                        event: PeerEvent::Connected,
                        error_kind: PeerErrorKind::Transient, // neutral, succès prévu
                    });
                    loop {
                        let job = loop {
                            let mut q = queue.lock().unwrap();
                            match q.front().map(|j| j[0].0) {
                                None => break None,
                                // Ne pas courir plus de 1024 blocs devant le dernier bloc connecté.
                                Some(h)
                                    if h > connected_w
                                        .load(std::sync::atomic::Ordering::Relaxed)
                                        .saturating_add(1024) =>
                                {
                                    drop(q);
                                    std::thread::sleep(std::time::Duration::from_millis(50));
                                }
                                Some(_) => break q.pop_front(),
                            }
                        };
                        let Some(job) = job else { break 'peer };
                        let want: Vec<Hash256> = job.iter().map(|(_, h)| *h).collect();
                        match fetch_blocks_raw(&mut peer, &want, WINDOW as usize) {
                            Ok(got) => {
                                let mut out = Vec::with_capacity(got.len());
                                let mut ok = true;
                                for ((h, _), (block, raw)) in job.iter().zip(got) {
                                    if block.check_basic().is_err() {
                                        ok = false;
                                        break;
                                    }
                                    out.push((*h, block, raw));
                                }
                                if ok && out.len() == job.len() {
                                    let _ = tx.send(WorkerMsg {
                                        peer_addr: addr,
                                        result: Ok(out),
                                        event: PeerEvent::JobCompleted,
                                        error_kind: PeerErrorKind::Transient,
                                    });
                                } else {
                                    queue.lock().unwrap().push_front(job);
                                    let _ = tx.send(WorkerMsg {
                                        peer_addr: addr,
                                        result: Err((vec![], "bloc invalide du pair".into())),
                                        event: PeerEvent::JobFailed,
                                        error_kind: PeerErrorKind::Protocol,
                                    });
                                    continue 'peer;
                                }
                            }
                            Err(e) => {
                                queue.lock().unwrap().push_front(job);
                                // Classifier l'erreur fetch_blocks_raw
                                let kind = PeerErrorKind::from_string(&e);
                                let _ = tx.send(WorkerMsg {
                                    peer_addr: addr,
                                    result: Err((vec![], e.to_string())),
                                    event: PeerEvent::JobFailed,
                                    error_kind: kind,
                                });
                                continue 'peer;
                            }
                        }
                    }
                }
            });
        }
        drop(tx);

        let mut since_flush = 0u32;
        loop {
            // Traiter les messages des workers (résultats + événements pairs)
            if let Ok(msg) = rx.try_recv() {
                on_peer_event(msg.peer_addr, msg.event, msg.error_kind);
                match msg.result {
                    Ok(items) => {
                        for (h, block, raw) in items {
                            ready.insert(h, (block, Some(raw)));
                        }
                    }
                    Err((_, err)) => {
                        if !err.is_empty() {
                            eprintln!("  IBD : un pair a échoué : {err}");
                        }
                    }
                }
            }

            while let Some((block, raw_opt)) = ready.remove(&next_connect) {
                if let Some(raw) = raw_opt {
                    if let Err(e) = blocks.put(next_connect, &raw) {
                        return Err(IbdError::Retry(e.to_string()));
                    }
                }
                let undo = utxo
                    .connect_block_with_mtp(&block, next_connect, &mut |h| {
                        HeaderHistory::median_time_past(headers, h)
                    })
                    .map_err(|e| IbdError::Fatal(format!("bloc {next_connect} : {e}")))?;
                undos.put_undo(next_connect, &undo).map_err(retry)?;
                next_connect += 1;
                connected.store(next_connect, std::sync::atomic::Ordering::Relaxed);
                crate::node::set_utxo_height(utxo.height() as u32);
                since_flush += 1;
                if since_flush >= FLUSH_EVERY || utxo.dirty_len() >= 100_000 {
                    blocks.sync().map_err(retry)?;
                    undos.sync().map_err(retry)?;
                    utxo.flush().map_err(retry)?;
                    progress(utxo.height(), utxo.dirty_len());
                    since_flush = 0;
                }
            }
            if next_connect > target {
                // Vider les messages restants
                while let Ok(msg) = rx.try_recv() {
                    on_peer_event(msg.peer_addr, msg.event, msg.error_kind);
                }
                break;
            }
            // Attendre le prochain message si la file ready est vide
            if ready.is_empty() {
                match rx.recv() {
                    Ok(msg) => {
                        on_peer_event(msg.peer_addr, msg.event, msg.error_kind);
                        match msg.result {
                            Ok(items) => {
                                for (h, block, raw) in items {
                                    ready.insert(h, (block, Some(raw)));
                                }
                            }
                            Err((_, err)) => {
                                if !err.is_empty() {
                                    eprintln!("  IBD : un pair a échoué : {err}");
                                }
                            }
                        }
                    }
                    Err(_) => {
                        return Err(IbdError::Retry(
                            "tous les pairs ont échoué pendant l'IBD parallèle".into(),
                        ));
                    }
                }
            }
        }
        blocks.sync().map_err(retry)?;
        undos.sync().map_err(retry)?;
        utxo.flush().map_err(retry)?;
        progress(utxo.height(), utxo.dirty_len());
        Ok(utxo.height())
    })
}
