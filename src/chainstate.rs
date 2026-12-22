//! Activation de la meilleure chaîne connue sur les stores (indexés par hauteur) et l'UTXO :
//! prolongement, réorganisations et retour à l'ancienne pointe si la nouvelle branche échoue.
//!
//! Ordre des écritures, pour qu'un arrêt brutal laisse toujours un état cohérent : l'UTXO est
//! d'abord ramené au point de fork (et écrit), `headers.dat` raccourci ; puis chaque bloc de la
//! nouvelle branche est connecté comme un simple prolongement (bloc, undo, en-tête, UTXO).

use std::collections::{HashMap, VecDeque};

use crate::block::Block;
use crate::consensus::check_block_consensus;
use crate::header::Hash256;
use crate::headertree::HeaderReject;
use crate::mining::{LocalNode, UtxoReadView};
use crate::pow::HeaderHistory;
use crate::store::HeaderSink;

/// Blocs gardés en mémoire hors de la chaîne active (en attente de leur parent, ou d'une
/// branche concurrente) ; les plus anciens sont oubliés au-delà.
pub const MAX_SIDE_BLOCKS: usize = 128;
/// Temps passé au plus à remettre au mempool les transactions des blocs retirés.
const MAX_MEMPOOL_RECHECK: std::time::Duration = std::time::Duration::from_secs(1);
/// Hashes de blocs manquants signalés au plus par `missing_blocks`.
pub const MAX_MISSING: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipChange {
    pub old_tip: Hash256,
    pub new_tip: Hash256,
    /// Blocs retirés de la chaîne active, la pointe d'abord.
    pub disconnected: Vec<Block>,
    /// Blocs connectés, dans l'ordre.
    pub connected: Vec<Hash256>,
}

#[derive(Debug)]
pub enum BlockOutcome {
    Connected(TipChange),
    Stored,
    Duplicate,
}

/// `Invalid` est un motif de bannissement ; `Missing` donne les blocs à demander ;
/// `UnknownParent` demande les en-têtes ; `Ignored` et `Storage` n'accusent personne.
#[derive(Debug)]
pub enum BlockReject {
    Invalid(String),
    Missing(Vec<Hash256>),
    UnknownParent,
    Ignored(&'static str),
    Storage(String),
}

/// Blocs hors chaîne active, bornés, les plus anciens oubliés d'abord.
#[derive(Default)]
pub struct BlockCache {
    map: HashMap<Hash256, Block>,
    order: VecDeque<Hash256>,
}

impl BlockCache {
    pub fn new() -> BlockCache {
        BlockCache::default()
    }

    pub fn contains(&self, hash: &Hash256) -> bool {
        self.map.contains_key(hash)
    }

    pub fn get(&self, hash: &Hash256) -> Option<&Block> {
        self.map.get(hash)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn insert(&mut self, block: Block) {
        let hash = block.header.hash();
        if self.map.insert(hash, block).is_none() {
            self.order.push_back(hash);
        }
        while self.map.len() > MAX_SIDE_BLOCKS {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }

    pub fn remove(&mut self, hash: &Hash256) -> Option<Block> {
        let b = self.map.remove(hash)?;
        self.order.retain(|h| h != hash);
        Some(b)
    }
}

/// Ajoute un bloc reçu (pair ou Stratum) et active la meilleure chaîne.
pub fn add_block(node: &mut LocalNode, block: Block) -> Result<BlockOutcome, BlockReject> {
    block
        .check_basic()
        .map_err(|e| BlockReject::Invalid(format!("check_basic: {e}")))?;
    let hash = block.header.hash();
    if let Some(h) = node.tree.height_of(&hash) {
        if node.tree.active_hash_at(h) == Some(hash) || node.side_blocks.contains(&hash) {
            return Ok(BlockOutcome::Duplicate);
        }
    }
    match node
        .tree
        .accept_header(block.header, crate::consensus::now())
    {
        Ok(_) => {}
        Err(HeaderReject::UnknownParent) => return Err(BlockReject::UnknownParent),
        Err(HeaderReject::Invalid(r)) => {
            return Err(BlockReject::Invalid(format!("consensus: {r}")))
        }
        Err(HeaderReject::ParentInvalid) => {
            return Err(BlockReject::Invalid("consensus: parent invalide".into()))
        }
        Err(HeaderReject::TooManySideHeaders) => {
            return Err(BlockReject::Ignored("trop d'en-têtes hors chaîne"))
        }
        Err(HeaderReject::TimeTooNew) => return Err(BlockReject::Ignored("time-too-new")),
    }
    node.side_blocks.insert(block);
    // Un autre bloc de la branche (fourni par un autre pair) peut être invalide : il est alors
    // marqué, et on recommence sans lui. Seul le bloc reçu ici peut accuser son expéditeur.
    // Chaque tour marque un bloc invalide de plus : la boucle se termine.
    let change = loop {
        let r = match activate_best_chain(node) {
            // La meilleure branche attend des blocs (peut-être jamais fournis) : une branche
            // complète de plus de travail que la chaîne active vaut mieux que rien.
            Err(BlockReject::Missing(m)) => match activate_available_branch(node) {
                Ok(None) => Err(BlockReject::Missing(m)),
                Ok(Some(change)) => Ok(change),
                Err(e) => Err(e),
            },
            r => r,
        };
        match r {
            Err(BlockReject::Invalid(reason)) => {
                if node.tree.is_invalid(&hash) {
                    return Err(BlockReject::Invalid(reason));
                }
                if node.tree.get(&hash).is_none() {
                    node.side_blocks.remove(&hash);
                    return Err(BlockReject::Ignored("descend d'un bloc invalide"));
                }
            }
            r => break r?,
        }
    };
    if change.new_tip != change.old_tip {
        Ok(BlockOutcome::Connected(change))
    } else {
        Ok(BlockOutcome::Stored)
    }
}

/// Blocs de la meilleure branche qui manquent pour l'activer, dans l'ordre (au plus `max`).
/// Parcourt la meilleure chaîne depuis le point de fork, sans la reconstruire entière.
pub fn missing_blocks(node: &LocalNode, max: usize) -> Vec<Hash256> {
    let mut out = Vec::new();
    let mut h = node.tree.fork_point() + 1;
    // Au plus `MAX_SIDE_BLOCKS` blocs déjà reçus peuvent précéder les manquants.
    let limit = h + (max + MAX_SIDE_BLOCKS) as u32;
    while out.len() < max && h < limit {
        let Some(hash) = node.tree.best_hash_at(h) else {
            break;
        };
        if !node.side_blocks.contains(&hash) {
            out.push(hash);
        }
        h += 1;
    }
    out
}

/// Connecte la meilleure branche aussi loin que ses blocs sont disponibles. Sans progrès
/// possible alors qu'une meilleure branche existe : `Missing`.
pub fn activate_best_chain(node: &mut LocalNode) -> Result<TipChange, BlockReject> {
    let old_tip = node.tree.active_tip();
    let unchanged = TipChange {
        old_tip,
        new_tip: old_tip,
        disconnected: vec![],
        connected: vec![],
    };
    if node.tree.best_tip() == old_tip {
        return Ok(unchanged);
    }
    let fork_h = node.tree.fork_point();
    let mut path = Vec::new();
    while let Some(hash) = node.tree.best_hash_at(fork_h + 1 + path.len() as u32) {
        if !node.side_blocks.contains(&hash) {
            break;
        }
        path.push(hash);
    }
    let active_h = node.utxo.height();
    let worth_it = !path.is_empty()
        && (fork_h == active_h || node.tree.work(path.last().unwrap()) > node.tree.work(&old_tip));
    if !worth_it {
        return Err(BlockReject::Missing(missing_blocks(node, MAX_MISSING)));
    }
    let (disconnected, connected) = switch_to(node, fork_h, &path)?;
    Ok(TipChange {
        old_tip,
        new_tip: node.tree.active_tip(),
        disconnected,
        connected,
    })
}

/// Active, parmi les branches dont tous les blocs sont là, celle de plus grand travail si elle
/// dépasse la chaîne active ; `None` sinon.
fn activate_available_branch(node: &mut LocalNode) -> Result<Option<TipChange>, BlockReject> {
    let old_tip = node.tree.active_tip();
    let mut work = node.tree.work(&old_tip);
    let mut found = None;
    for tip in node.side_blocks.map.keys() {
        if node.tree.work(tip) > work {
            if let Some(branch) = available_branch(node, tip) {
                work = node.tree.work(tip);
                found = Some(branch);
            }
        }
    }
    let Some((fork_h, path)) = found else {
        return Ok(None);
    };
    let (disconnected, connected) = switch_to(node, fork_h, &path)?;
    Ok(Some(TipChange {
        old_tip,
        new_tip: node.tree.active_tip(),
        disconnected,
        connected,
    }))
}

/// Hauteur de fork et blocs à connecter pour atteindre `tip`, s'ils sont tous là.
fn available_branch(node: &LocalNode, tip: &Hash256) -> Option<(u32, Vec<Hash256>)> {
    let mut path = Vec::new();
    let mut cur = *tip;
    loop {
        let h = node.tree.height_of(&cur)?;
        if node.tree.active_hash_at(h) == Some(cur) {
            path.reverse();
            return Some((h, path));
        }
        let b = node.side_blocks.get(&cur)?;
        path.push(cur);
        cur = b.header.prev_block;
    }
}

/// Premiers blocs manquants (au plus `max`) de la branche `tip`, si elle a plus de travail que
/// la chaîne active sans faire partie de la meilleure chaîne (celle-ci : `missing_blocks`).
/// Seuls les `MAX_SIDE_BLOCKS` premiers blocs après le fork comptent, ce qui tient en mémoire :
/// s'ils ne suffisent pas à dépasser la chaîne active, rien n'est demandé.
pub fn missing_on_branch(node: &LocalNode, tip: &Hash256, max: usize) -> Vec<Hash256> {
    let tree = &node.tree;
    let active_work = tree.work(&tree.active_tip());
    let Some(height) = tree.height_of(tip) else {
        return vec![];
    };
    if tree.best_hash_at(height) == Some(*tip) || tree.work(tip) <= active_work {
        return vec![];
    }
    let Some(fork) = tree.common_with_active(tip) else {
        return vec![];
    };
    let Some(mut cur) = tree.ancestor(tip, height.min(fork + MAX_SIDE_BLOCKS as u32)) else {
        return vec![];
    };
    if tree.work(&cur) <= active_work {
        return vec![];
    }
    let mut path = Vec::new();
    while tree.height_of(&cur).is_some_and(|h| h > fork) {
        path.push(cur);
        cur = tree.get(&cur).unwrap().prev_block;
    }
    path.into_iter()
        .rev()
        .filter(|h| !node.side_blocks.contains(h))
        .take(max)
        .collect()
}

/// Lit le bloc actif de hauteur `h`.
fn read_block(node: &mut LocalNode, h: u32) -> Result<Block, BlockReject> {
    let raw = node
        .blocks
        .get(h)
        .map_err(|e| BlockReject::Storage(format!("lecture bloc {h} : {e}")))?
        .ok_or_else(|| BlockReject::Storage(format!("bloc {h} absent")))?;
    Block::parse(&raw).map_err(|e| BlockReject::Storage(format!("bloc {h} illisible : {e}")))
}

/// Ramène UTXO, `headers.dat` et la chaîne active de l'arbre à la hauteur `fork_h`.
fn rewind_to_fork(node: &mut LocalNode, fork_h: u32) -> Result<(), BlockReject> {
    if node.utxo.height() == fork_h {
        return Ok(());
    }
    let LocalNode {
        utxo,
        blocks,
        undos,
        headers,
        tree,
        ..
    } = node;
    utxo.reorg_to(fork_h, blocks, undos)
        .map_err(BlockReject::Storage)?;
    let fork_hash = tree
        .active_hash_at(fork_h)
        .ok_or_else(|| BlockReject::Storage(format!("hauteur de fork {fork_h} inconnue")))?;
    if !HeaderSink::rewind_to(headers, &fork_hash) {
        return Err(BlockReject::Storage(
            "headers.dat : point de fork introuvable".into(),
        ));
    }
    headers
        .flush()
        .map_err(|e| BlockReject::Storage(format!("headers.dat : {e}")))?;
    tree.set_active_tip(&fork_hash);
    crate::node::set_headers_height(fork_h);
    crate::node::set_utxo_height(fork_h);
    Ok(())
}

/// Passe de la chaîne active à `path` (au-dessus de `fork_h`). Si un bloc de `path` est
/// invalide, il est marqué, l'ancienne chaîne est reconnectée, et `Invalid` est rendu.
fn switch_to(
    node: &mut LocalNode,
    fork_h: u32,
    path: &[Hash256],
) -> Result<(Vec<Block>, Vec<Hash256>), BlockReject> {
    let active_h = node.utxo.height();
    let mut old_blocks = Vec::new(); // la pointe d'abord
    for h in (fork_h + 1..=active_h).rev() {
        old_blocks.push(read_block(node, h)?);
    }
    rewind_to_fork(node, fork_h)?;
    let mut connected = Vec::new();
    let mut failure = None;
    for hash in path {
        let block = node
            .side_blocks
            .get(hash)
            .cloned()
            .expect("bloc disponible");
        match connect_tip(node, &block) {
            Ok(()) => connected.push(*hash),
            Err(BlockReject::Invalid(r)) => {
                failure = Some((*hash, r));
                break;
            }
            Err(e) => return Err(e),
        }
    }
    if let Some((bad, reason)) = failure {
        node.tree.mark_invalid(&bad);
        node.side_blocks.remove(&bad);
        rewind_to_fork(node, fork_h)?;
        for b in old_blocks.iter().rev() {
            connect_tip(node, b).map_err(|e| {
                BlockReject::Storage(format!("restauration de l'ancienne chaîne : {e:?}"))
            })?;
        }
        return Err(BlockReject::Invalid(reason));
    }
    for hash in &connected {
        node.side_blocks.remove(hash);
    }
    // Réorganisation : les transactions des blocs retirés reviennent au mempool (les plus
    // anciennes d'abord), puis tout son contenu est revérifié sur la nouvelle chaîne (entrées
    // disparues, dépendances changées) : une seule transaction périmée invaliderait les blocs
    // minés ici.
    let LocalNode {
        headers,
        utxo,
        mempool,
        ..
    } = node;
    let height = utxo.height();
    if !old_blocks.is_empty() {
        let mtp = HeaderHistory::median_time_past(headers, height);
        let kept = mempool.take_ordered();
        let returned = old_blocks.iter().rev().flat_map(|b| b.txs.iter().skip(1));
        let start = std::time::Instant::now();
        for tx in returned.cloned() {
            if start.elapsed() > MAX_MEMPOOL_RECHECK {
                break; // le verrou du nœud ne doit pas rester tenu
            }
            let _ = mempool.accept_tx(tx, &mut UtxoReadView(utxo), height, mtp);
        }
        // Celles du mempool sont toutes gardées si leurs entrées existent encore : leurs
        // scripts sont déjà vérifiés.
        for tx in kept {
            let _ = mempool.readmit(tx, &mut UtxoReadView(utxo), height, mtp);
        }
    }
    for b in &old_blocks {
        node.side_blocks.insert(b.clone());
    }
    Ok((old_blocks, connected))
}

/// Connecte `block` au-dessus de la pointe active et l'écrit (bloc, undo, en-tête, UTXO).
fn connect_tip(node: &mut LocalNode, block: &Block) -> Result<(), BlockReject> {
    let height = node.utxo.height() + 1;
    let LocalNode {
        headers,
        blocks,
        undos,
        utxo,
        mempool,
        tree,
        ..
    } = node;
    check_block_consensus(block, height, headers, crate::consensus::now())
        .map_err(|e| BlockReject::Invalid(format!("consensus: {e}")))?;
    let undo = utxo
        .connect_block_with_mtp(block, height, &mut |h| {
            HeaderHistory::median_time_past(headers, h)
        })
        .map_err(|e| {
            if e.reason.starts_with("utxo-db") {
                BlockReject::Storage(format!("connect_block: {e}"))
            } else {
                BlockReject::Invalid(format!("connect_block: {e}"))
            }
        })?;
    let storage = |e: std::io::Error| BlockReject::Storage(e.to_string());
    blocks
        .put(height, &block.serialize(true))
        .map_err(storage)?;
    undos.put_undo(height, &undo).map_err(storage)?;
    let hash = block.header.hash();
    HeaderSink::push(headers, block.header, hash).map_err(BlockReject::Storage)?;
    blocks.sync().map_err(storage)?;
    undos.sync().map_err(storage)?;
    headers.flush().map_err(storage)?;
    utxo.flush().map_err(storage)?;
    mempool.remove_for_block(block);
    tree.set_active_tip(&hash);
    crate::node::set_headers_height(height);
    crate::node::set_utxo_height(height);
    Ok(())
}

/// Outils de test : blocs regtest valides au-dessus de n'importe quel en-tête connu.
#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use crate::block::encode_bip34_height;
    use crate::header::BlockHeader;
    use crate::headertree::BranchHistory;
    use crate::params;
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};

    pub fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("monnaie-cs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    pub fn coinbase(height: u32, value: i64, tag: u8) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: [encode_bip34_height(height), vec![tag]].concat(),
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: vec![0x51],
            }],
            witnesses: vec![],
            lock_time: 0,
        }
    }

    /// Bloc valide au-dessus de `parent` (connu de l'arbre du nœud), marqué `tag`.
    pub fn block_on(n: &LocalNode, parent: &Hash256, txs: Vec<Transaction>, tag: u8) -> Block {
        let p = *n.tree.get(parent).unwrap();
        let height = n.tree.height_of(parent).unwrap() + 1;
        let mut hist = BranchHistory::new(&n.tree, *parent);
        let bits = crate::consensus::next_bits(&mut hist, height - 1);
        let mut all = vec![coinbase(height, 50 * params::COIN, tag)];
        all.extend(txs);
        let mut b = Block {
            header: BlockHeader {
                version: 0x2000_0000,
                prev_block: *parent,
                merkle_root: [0; 32],
                time: p.time + 60,
                bits,
                nonce: 0,
            },
            txs: all,
        };
        b.header.merkle_root = b.compute_merkle_root().0;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        b
    }

    /// Ajoute `count` blocs au-dessus de `from` ; renvoie leurs hashes et le dernier résultat.
    pub fn grow(n: &mut LocalNode, from: Hash256, count: usize, tag: u8) -> Vec<Hash256> {
        let mut tip = from;
        let mut out = Vec::new();
        for _ in 0..count {
            let b = block_on(n, &tip, vec![], tag);
            tip = b.header.hash();
            add_block(n, b).unwrap();
            out.push(tip);
        }
        out
    }

    pub fn g() -> Hash256 {
        BlockHeader::genesis().hash()
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use crate::block::Block;
    use crate::mining::{LocalTemplateSource, TemplateSource};
    use crate::node::open_node;
    use crate::params;
    use crate::store::HeaderSink;
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
    use std::sync::{Arc, Mutex};

    fn assert_consistent(n: &mut LocalNode, tip: &Hash256, height: u32) {
        assert_eq!(n.utxo.tip(), *tip);
        assert_eq!(n.utxo.height(), height);
        assert_eq!(n.headers.tip_hash(), *tip);
        assert_eq!(HeaderSink::height(&n.headers), height);
        assert_eq!(n.tree.active_tip(), *tip);
        let raw = n.blocks.get(height).unwrap().unwrap();
        assert_eq!(Block::parse(&raw).unwrap().header.hash(), *tip);
        assert!(n.undos.have(height));
    }

    #[test]
    fn withheld_block_does_not_stop_the_local_chain() {
        // Deux en-têtes annoncés dont les blocs n'arrivent jamais : les blocs minés ici se
        // connectent quand même, et la chaîne locale redevient la meilleure à égalité.
        let dir = temp_dir("withheld");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 3, 1).last().unwrap();
        let mut hidden = base;
        for _ in 0..2 {
            let b = block_on(&n, &hidden, vec![], 9);
            hidden = b.header.hash();
            n.tree
                .accept_header(b.header, crate::consensus::now())
                .unwrap();
        }
        let mut tip = base;
        for i in 0..2 {
            let b = block_on(&n, &tip, vec![], 1);
            tip = b.header.hash();
            assert!(matches!(
                add_block(&mut n, b),
                Ok(BlockOutcome::Connected(_))
            ));
            assert_consistent(&mut n, &tip, 4 + i);
        }
        assert_eq!(n.tree.best_tip(), tip, "à égalité, la chaîne connectée");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_branch_activated_out_of_order_despite_withheld_best() {
        let dir = temp_dir("outoforder");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 3, 1).last().unwrap();
        let mut extend = |tag: u8, count: usize| {
            let mut tip = base;
            let mut out = Vec::new();
            for _ in 0..count {
                let b = block_on(&n, &tip, vec![], tag);
                tip = b.header.hash();
                n.tree
                    .accept_header(b.header, crate::consensus::now())
                    .unwrap();
                out.push(b);
            }
            out
        };
        extend(9, 3); // jamais fournis
        let good = extend(1, 2);
        let tip = good[1].header.hash();
        assert!(add_block(&mut n, good[1].clone()).is_err());
        add_block(&mut n, good[0].clone()).unwrap();
        assert_consistent(&mut n, &tip, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_block_not_blamed_for_an_invalid_child() {
        // L'enfant invalide (coinbase trop grosse) arrive d'abord, d'un tricheur ; le parent
        // valide, d'un pair honnête, est connecté et n'est pas déclaré invalide.
        let dir = temp_dir("badchild");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 2, 1).last().unwrap();
        let good = block_on(&n, &base, vec![], 1);
        let tip = good.header.hash();
        n.tree
            .accept_header(good.header, crate::consensus::now())
            .unwrap();
        let mut bad = block_on(&n, &tip, vec![], 1);
        bad.txs[0].outputs[0].value += 1;
        bad.header.merkle_root = bad.compute_merkle_root().0;
        while !bad.header.check_pow() {
            bad.header.nonce += 1;
        }
        let bad_hash = bad.header.hash();
        assert!(matches!(
            add_block(&mut n, bad),
            Err(BlockReject::Missing(_))
        ));
        assert!(matches!(
            add_block(&mut n, good),
            Ok(BlockOutcome::Connected(_))
        ));
        assert_consistent(&mut n, &tip, 3);
        assert!(n.tree.is_invalid(&bad_hash));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_side_branch_requested_from_its_start() {
        // Première synchronisation : la meilleure branche est retenue, l'honnête dépasse
        // MAX_SIDE_BLOCKS. Elle est demandée depuis le début et connectée au fur et à mesure.
        let dir = temp_dir("longside");
        let mut n = open_node(&dir).unwrap();
        let mut branch = |tag: u8, count: usize| {
            let mut tip = g();
            let mut out = Vec::new();
            for _ in 0..count {
                let b = block_on(&n, &tip, vec![], tag);
                tip = b.header.hash();
                n.tree
                    .accept_header(b.header, crate::consensus::now())
                    .unwrap();
                out.push(b);
            }
            out
        };
        branch(9, 2 * MAX_SIDE_BLOCKS + 2);
        let side = branch(2, 2 * MAX_SIDE_BLOCKS + 1);
        let tip = side.last().unwrap().header.hash();
        let mut got = 0;
        while got < side.len() {
            let ask = missing_on_branch(&n, &tip, 16);
            assert_eq!(ask.first(), Some(&side[got].header.hash()));
            for _ in &ask {
                add_block(&mut n, side[got].clone()).unwrap();
                got += 1;
            }
        }
        assert_consistent(&mut n, &tip, side.len() as u32);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn side_branch_that_cannot_win_in_memory_is_not_requested() {
        let dir = temp_dir("nowin");
        let mut n = open_node(&dir).unwrap();
        grow(&mut n, g(), MAX_SIDE_BLOCKS + 2, 1);
        let mut branch = |tag: u8, count: usize| {
            let mut tip = g();
            for _ in 0..count {
                let h = block_on(&n, &tip, vec![], tag).header;
                tip = h.hash();
                n.tree.accept_header(h, crate::consensus::now()).unwrap();
            }
            tip
        };
        branch(9, MAX_SIDE_BLOCKS + 5);
        let side = branch(2, MAX_SIDE_BLOCKS + 4);
        assert!(missing_on_branch(&n, &side, 16).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_far_from_best_still_shares_common_blocks() {
        let dir = temp_dir("common");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 5, 1).last().unwrap();
        let mut branch = |tag: u8, count: usize| {
            let mut tip = base;
            for _ in 0..count {
                let h = block_on(&n, &tip, vec![], tag).header;
                tip = h.hash();
                n.tree.accept_header(h, crate::consensus::now()).unwrap();
            }
            tip
        };
        branch(9, 2 * MAX_SIDE_BLOCKS + 2);
        let side = branch(2, 2 * MAX_SIDE_BLOCKS);
        assert_eq!(n.tree.common_with_best(&side), Some(5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorg_drops_mempool_txs_that_lost_their_inputs() {
        let spend = |txid: Hash256, value: i64, script: Vec<u8>| Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint { txid, vout: 0 },
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: script,
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let dir = temp_dir("stalemempool");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 101, 1).last().unwrap();
        let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap())
            .unwrap()
            .txs[0]
            .txid();
        // Parent confirmé dans un bloc (sortie non standard : ne revient pas au mempool).
        let parent = spend(cb, 49 * params::COIN, vec![0x51]);
        let child = spend(
            parent.txid(),
            48 * params::COIN,
            crate::address::p2wpkh_script(&[5; 20]),
        );
        let b = block_on(&n, &base, vec![parent], 1);
        add_block(&mut n, b).unwrap();
        {
            let LocalNode { mempool, utxo, .. } = &mut n;
            mempool
                .accept_tx(child, &mut UtxoReadView(utxo), 102, 0)
                .unwrap();
        }
        let first = block_on(&n, &base, vec![], 2);
        let from = first.header.hash();
        add_block(&mut n, first).unwrap();
        let tip = *grow(&mut n, from, 1, 2).last().unwrap();
        assert_consistent(&mut n, &tip, 103);
        assert_eq!(n.mempool.len(), 0, "l'enfant n'a plus d'entrée");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extend_tip_like_submit_block() {
        let dir = temp_dir("extend");
        let mut n = open_node(&dir).unwrap();
        let b = block_on(&n, &g(), vec![], 1);
        let hash = b.header.hash();
        match add_block(&mut n, b.clone()).unwrap() {
            BlockOutcome::Connected(c) => {
                assert_eq!((c.old_tip, c.new_tip), (g(), hash));
                assert_eq!(c.connected, vec![hash]);
                assert!(c.disconnected.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert_consistent(&mut n, &hash, 1);
        assert!(matches!(add_block(&mut n, b), Ok(BlockOutcome::Duplicate)));
        // Le Stratum passe par le même chemin.
        let b2 = block_on(&n, &hash, vec![], 2);
        let node = Arc::new(Mutex::new(n));
        LocalTemplateSource::new(Arc::clone(&node))
            .submit_block(&b2)
            .unwrap();
        let mut n = node.lock().unwrap();
        assert_consistent(&mut n, &b2.header.hash(), 2);
        assert_eq!(n.pending_relay.len(), 1);
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorg_to_more_work() {
        let dir = temp_dir("reorg");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let mut tip = a[0];
        let mut outcomes = Vec::new();
        let mut b = Vec::new();
        for _ in 0..4 {
            let blk = block_on(&n, &tip, vec![], 2);
            tip = blk.header.hash();
            b.push(tip);
            outcomes.push(add_block(&mut n, blk).unwrap());
        }
        // b[0] (hauteur 2) et b[1] (hauteur 3, travail égal à a[2]) : gardés. b[2] : plus de
        // travail, réorganisation. b[3] : simple prolongement.
        assert!(matches!(outcomes[0], BlockOutcome::Stored));
        assert!(matches!(outcomes[1], BlockOutcome::Stored));
        match &outcomes[2] {
            BlockOutcome::Connected(c) => {
                assert_eq!(c.old_tip, a[2]);
                assert_eq!(c.new_tip, b[2]);
                assert_eq!(
                    c.disconnected
                        .iter()
                        .map(|x| x.header.hash())
                        .collect::<Vec<_>>(),
                    vec![a[2], a[1]]
                );
                assert_eq!(c.connected, b[..3].to_vec());
            }
            other => panic!("{other:?}"),
        }
        match &outcomes[3] {
            BlockOutcome::Connected(c) => {
                assert!(c.disconnected.is_empty());
                assert_eq!(c.connected, vec![b[3]]);
            }
            other => panic!("{other:?}"),
        }
        assert_consistent(&mut n, &b[3], 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn less_work_branch_is_stored_not_connected() {
        let dir = temp_dir("lesswork");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let blk = block_on(&n, &a[0], vec![], 2);
        assert!(matches!(add_block(&mut n, blk), Ok(BlockOutcome::Stored)));
        assert_consistent(&mut n, &a[2], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_block_in_new_branch_restores_old_tip() {
        let dir = temp_dir("badbranch");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let b2 = block_on(&n, &a[0], vec![], 2);
        add_block(&mut n, b2.clone()).unwrap();
        // b3 : coinbase trop grosse (en-tête valide, bloc invalide).
        let mut b3 = block_on(&n, &b2.header.hash(), vec![], 2);
        b3.txs[0].outputs[0].value = 51 * params::COIN;
        b3.header.merkle_root = b3.compute_merkle_root().0;
        while !b3.header.check_pow() {
            b3.header.nonce += 1;
        }
        assert!(matches!(
            add_block(&mut n, b3.clone()),
            Ok(BlockOutcome::Stored)
        ));
        let b4 = block_on(&n, &b3.header.hash(), vec![], 2);
        let res = add_block(&mut n, b4.clone());
        // b3 est fautif, pas b4 : l'expéditeur de b4 n'est pas accusé.
        assert!(matches!(res, Err(BlockReject::Ignored(_))), "{res:?}");
        assert_consistent(&mut n, &a[2], 3);
        assert_eq!(n.tree.best_tip(), a[2]);
        assert!(n.tree.is_invalid(&b3.header.hash()));
        assert!(n.tree.get(&b4.header.hash()).is_none());
        // L'ancienne chaîne est intacte : blocs, undo, et elle se prolonge.
        let raw = n.blocks.get(2).unwrap().unwrap();
        assert_eq!(Block::parse(&raw).unwrap().header.hash(), a[1]);
        let a4 = grow(&mut n, a[2], 1, 1);
        assert_consistent(&mut n, &a4[0], 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_after_reorg_keeps_new_tip() {
        let dir = temp_dir("restart");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let b = grow(&mut n, a[0], 4, 2);
        assert_consistent(&mut n, &b[3], 5);
        drop(n);
        let n = open_node(&dir).unwrap();
        let node = Arc::new(Mutex::new(n));
        let tpl = LocalTemplateSource::new(Arc::clone(&node))
            .get_block_template()
            .unwrap();
        assert_eq!(tpl.height, 6);
        assert_eq!(tpl.previousblockhash, b[3]);
        let mut n = node.lock().unwrap();
        assert_consistent(&mut n, &b[3], 5);
        assert_eq!(n.tree.best_tip(), b[3]);
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnected_txs_return_to_mempool() {
        let dir = temp_dir("mempool");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 101, 1);
        let first = Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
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
        let mut with_tx = block_on(&n, &a[100], vec![spend.clone()], 1);
        with_tx.txs[0].outputs[0].value = 51 * params::COIN; // 50 + 1 de frais
        with_tx.header.merkle_root = with_tx.compute_merkle_root().0;
        while !with_tx.header.check_pow() {
            with_tx.header.nonce += 1;
        }
        add_block(&mut n, with_tx).unwrap();
        assert!(!n.mempool.contains(&spend.txid()));
        grow(&mut n, a[100], 2, 2);
        assert_eq!(n.utxo.height(), 103);
        assert!(n.mempool.contains(&spend.txid()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_parent_block_requested() {
        let dir = temp_dir("missing");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 1, 1);
        let b2 = block_on(&n, &a[0], vec![], 2);
        n.tree
            .accept_header(b2.header, crate::consensus::now())
            .unwrap();
        let b3 = block_on(&n, &b2.header.hash(), vec![], 2);
        let res = add_block(&mut n, b3);
        assert!(
            matches!(&res, Err(BlockReject::Missing(m)) if *m == vec![b2.header.hash()]),
            "{res:?}"
        );
        // Le bloc manquant arrive : les deux sont connectés.
        assert!(matches!(
            add_block(&mut n, b2),
            Ok(BlockOutcome::Connected(_))
        ));
        assert_eq!(n.utxo.height(), 3);
        // Bloc dont même l'en-tête parent est inconnu.
        let mut orphan = block_on(&n, &n.tree.best_tip(), vec![], 3);
        orphan.header.prev_block = [9; 32];
        assert!(matches!(
            add_block(&mut n, orphan),
            Err(BlockReject::UnknownParent)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
