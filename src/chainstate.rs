//! Activation de la meilleure chaîne connue sur les stores (indexés par hauteur) et l'UTXO :
//! prolongement, réorganisations et retour à l'ancienne pointe si la nouvelle branche échoue.
//!
//! Ordre des écritures, pour qu'un arrêt brutal laisse toujours un état cohérent : l'UTXO est
//! d'abord ramené au point de fork (et écrit), `headers.dat` raccourci ; puis chaque bloc de la
//! nouvelle branche est connecté comme un simple prolongement (bloc, undo, en-tête, UTXO).
//!
//! L'UTXO en mémoire fait foi : après une erreur de disque, `align` y ramène `headers.dat` et la
//! chaîne active de l'arbre, et `retry` reprend le changement de chaîne interrompu.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use crate::block::Block;
use crate::consensus::check_block_consensus;
use crate::header::Hash256;
use crate::headertree::HeaderReject;
use crate::mining::{LocalNode, UtxoReadView};
use crate::pow::HeaderHistory;
use crate::store::HeaderSink;

/// Blocs gardés en mémoire hors de la chaîne active (en attente de leur parent, ou d'une
/// branche concurrente). Au-delà, les plus anciens passent sur le disque s'ils sont de la
/// meilleure chaîne (sa preuve de travail en limite le nombre), sinon ils sont oubliés.
pub const MAX_SIDE_BLOCKS: usize = 128;
/// Un changement de chaîne écrit l'UTXO tous les `FLUSH_EVERY` blocs, et au dernier.
const FLUSH_EVERY: usize = 64;
/// Temps passé au plus à remettre au mempool les transactions des blocs retirés.
const MAX_MEMPOOL_RECHECK: std::time::Duration = std::time::Duration::from_secs(1);
/// Changement de chaîne assez profond pour être signalé.
const DEEP_REORG: usize = 10;
/// Hashes de blocs manquants signalés au plus par `missing_blocks`.
pub const MAX_MISSING: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipChange {
    pub old_tip: Hash256,
    pub new_tip: Hash256,
    /// Blocs retirés de la chaîne active, la pointe d'abord.
    pub disconnected: Vec<Hash256>,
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

/// Blocs hors chaîne active : `MAX_SIDE_BLOCKS` en mémoire, les plus anciens écartés d'abord,
/// vers `dir` pour ceux qu'il faut garder. Le dossier est vidé à l'ouverture.
pub struct BlockCache {
    map: HashMap<Hash256, Block>,
    order: VecDeque<Hash256>,
    dir: PathBuf,
    spilled: HashSet<Hash256>,
}

impl BlockCache {
    pub fn new(dir: &Path) -> BlockCache {
        if let Ok(files) = std::fs::read_dir(dir) {
            for f in files.flatten() {
                if f.path().extension().is_some_and(|e| e == "blk") {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        BlockCache {
            map: HashMap::new(),
            order: VecDeque::new(),
            dir: dir.to_path_buf(),
            spilled: HashSet::new(),
        }
    }

    fn file(&self, hash: &Hash256) -> PathBuf {
        self.dir
            .join(format!("{}.blk", crate::header::internal_to_hex(hash)))
    }

    pub fn contains(&self, hash: &Hash256) -> bool {
        self.map.contains_key(hash) || self.spilled.contains(hash)
    }

    pub fn get(&self, hash: &Hash256) -> Option<Block> {
        if let Some(b) = self.map.get(hash) {
            return Some(b.clone());
        }
        if !self.spilled.contains(hash) {
            return None;
        }
        let b = Block::parse(&std::fs::read(self.file(hash)).ok()?).ok()?;
        (b.header.hash() == *hash).then_some(b)
    }

    pub fn len(&self) -> usize {
        self.map.len() + self.spilled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Garde `block` ; ceux qui débordent de la mémoire vont sur le disque si `keep`, sinon
    /// sont oubliés. Erreur : un bloc à garder n'a pas pu être écrit (il est oublié).
    pub fn insert(&mut self, block: Block, keep: &dyn Fn(&Hash256) -> bool) -> io::Result<()> {
        let hash = block.header.hash();
        if self.contains(&hash) {
            return Ok(());
        }
        self.map.insert(hash, block);
        self.order.push_back(hash);
        let mut res = Ok(());
        while self.map.len() > MAX_SIDE_BLOCKS {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            let Some(b) = self.map.remove(&old) else {
                continue;
            };
            if keep(&old) {
                match std::fs::create_dir_all(&self.dir)
                    .and_then(|()| std::fs::write(self.file(&old), b.serialize(true)))
                {
                    Ok(()) => {
                        self.spilled.insert(old);
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(self.file(&old));
                        res = Err(e);
                    }
                }
            }
        }
        res
    }

    pub fn remove(&mut self, hash: &Hash256) {
        if self.map.remove(hash).is_some() {
            self.order.retain(|h| h != hash);
        }
        if self.spilled.remove(hash) {
            let _ = std::fs::remove_file(self.file(hash));
        }
    }

    /// Oublie les blocs sur disque qui ne sont plus à garder.
    fn prune(&mut self, keep: &dyn Fn(&Hash256) -> bool) {
        let drop: Vec<Hash256> = self.spilled.iter().filter(|h| !keep(h)).copied().collect();
        for h in drop {
            self.remove(&h);
        }
    }
}

/// Bloc de la meilleure chaîne connue ou de la chaîne choisie à la main, pas encore connecté.
pub(crate) fn wanted(tree: &crate::headertree::HeaderTree, hash: &Hash256) -> bool {
    tree.height_of(hash).is_some_and(|h| {
        (tree.best_hash_at(h) == Some(*hash) || tree.leads_to_chosen(hash))
            && tree.active_hash_at(h) != Some(*hash)
    })
}

/// Ajoute un bloc reçu (pair ou Stratum) et active la meilleure chaîne.
pub fn add_block(node: &mut LocalNode, block: Block) -> Result<BlockOutcome, BlockReject> {
    block
        .check_basic()
        .map_err(|e| BlockReject::Invalid(format!("check_basic: {e}")))?;
    let hash = block.header.hash();
    if let Some(h) = node.tree.height_of(&hash) {
        if node.tree.active_hash_at(h) == Some(hash) {
            return Ok(BlockOutcome::Duplicate);
        }
        if node.side_blocks.contains(&hash) {
            // Déjà là : sa connexion a pu échouer (erreur de disque), elle est retentée.
            return Ok(match retry(node) {
                Some(change) => BlockOutcome::Connected(change),
                None => BlockOutcome::Duplicate,
            });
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
        Err(HeaderReject::Unverified) => {
            return Err(BlockReject::Ignored(crate::randomx::UNAVAILABLE))
        }
    }
    {
        let LocalNode {
            side_blocks, tree, ..
        } = &mut *node;
        if let Err(e) = side_blocks.insert(block, &|h| wanted(tree, h)) {
            eprintln!("bloc en attente non gardé : {e}");
        }
    }
    // Un autre bloc de la branche (fourni par un autre pair) peut être invalide : il est alors
    // marqué, et on recommence sans lui. Seul le bloc reçu ici peut accuser son expéditeur.
    // Chaque tour marque un bloc invalide de plus : la boucle se termine.
    let change = loop {
        let r = match activate(node) {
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
        #[cfg(not(target_arch = "wasm32"))]
        notify_tip(node, &change.new_tip);
        Ok(BlockOutcome::Connected(change))
    } else {
        Ok(BlockOutcome::Stored)
    }
}

/// Reprend un changement de chaîne resté en plan (erreur de disque) si tous les blocs de la
/// meilleure branche sont là. Le dernier bloc connecté est à annoncer (`pending_relay`).
pub fn retry(node: &mut LocalNode) -> Option<TipChange> {
    if node
        .retry_wait
        .is_some_and(|(_, until)| std::time::Instant::now() < until)
    {
        return None;
    }
    if let Err(e) = align(node) {
        retry_later(node, &e);
        return None;
    }
    let ready = node
        .tree
        .chosen()
        .is_some_and(|c| available_branch(node, &c).is_some());
    let up_to_date = node.tree.best_tip() == node.tree.active_tip();
    if !ready && (up_to_date || !missing_blocks(node, 1).is_empty()) {
        node.retry_wait = None;
        return None;
    }
    match activate(node) {
        Ok(change) if change.new_tip != change.old_tip => {
            node.retry_wait = None;
            let h = node.utxo.height();
            if let Ok(b) = read_block(node, h) {
                node.pending_relay.push(b);
            }
            #[cfg(not(target_arch = "wasm32"))]
            notify_tip(node, &change.new_tip);
            Some(change)
        }
        Ok(_) => None,
        Err(e) => {
            retry_later(node, &e);
            None
        }
    }
}

/// Retient les notifications pendant le rattrapage des anciens blocs.
#[cfg(not(target_arch = "wasm32"))]
fn notify_tip(node: &LocalNode, tip: &Hash256) {
    if let Some(zmq) = &node.zmq {
        if node.tree.best_tip() == *tip
            || node
                .tree
                .get(tip)
                .is_some_and(|h| crate::consensus::now().saturating_sub(h.time) < 24 * 3600)
        {
            zmq.publish(tip);
        }
    }
}

/// Espace les reprises après une erreur de disque : 2 s, 4 s, 8 s… jusqu'à 5 minutes.
fn retry_later(node: &mut LocalNode, e: &BlockReject) {
    if !matches!(e, BlockReject::Storage(_)) {
        eprintln!("reprise de la chaîne : {e:?}");
        return;
    }
    let fails = node.retry_wait.map_or(0, |(n, _)| n).saturating_add(1);
    let secs = 2u64.pow(fails.min(9)).min(300);
    eprintln!("reprise de la chaîne : {e:?} ; nouvel essai dans {secs} s");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    node.retry_wait = Some((fails, until));
}

/// Blocs de la meilleure branche qui manquent pour l'activer, dans l'ordre (au plus `max`), et
/// au plus `MAX_SIDE_BLOCKS` au-delà du premier : l'avance prise sur un bloc en retard est
/// bornée. Parcourt la meilleure chaîne depuis le point de fork, sans la reconstruire entière.
pub fn missing_blocks(node: &LocalNode, max: usize) -> Vec<Hash256> {
    let mut out = Vec::new();
    let mut h = node.tree.fork_point() + 1;
    let mut limit = u32::MAX;
    while out.len() < max && h < limit {
        let Some(hash) = node.tree.best_hash_at(h) else {
            break;
        };
        if !node.side_blocks.contains(&hash) {
            if out.is_empty() {
                limit = h + MAX_SIDE_BLOCKS as u32;
            }
            out.push(hash);
        }
        h += 1;
    }
    out
}

/// Blocs qui manquent pour passer sur la chaîne choisie à la main, avec les mêmes limites que
/// `missing_blocks`.
pub fn missing_chosen(node: &LocalNode, max: usize) -> Vec<Hash256> {
    let tree = &node.tree;
    let Some((chosen, fork)) = tree
        .chosen()
        .and_then(|c| Some((c, tree.common_with_active(&c)?)))
    else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut limit = u32::MAX;
    for h in fork + 1..=tree.height_of(&chosen).unwrap_or(0) {
        if out.len() >= max || h >= limit {
            break;
        }
        let Some(hash) = tree.ancestor(&chosen, h) else {
            break;
        };
        if !node.side_blocks.contains(&hash) {
            if out.is_empty() {
                limit = h.saturating_add(MAX_SIDE_BLOCKS as u32);
            }
            out.push(hash);
        }
    }
    out
}

/// Passe sur la chaîne choisie à la main si tous ses blocs sont là, sinon sur la meilleure.
fn activate(node: &mut LocalNode) -> Result<TipChange, BlockReject> {
    align(node)?;
    let branch = node.tree.chosen().and_then(|c| available_branch(node, &c));
    let Some((fork_h, path)) = branch else {
        return activate_best_chain(node);
    };
    let old_tip = node.tree.active_tip();
    let (disconnected, connected) = if path.is_empty() {
        (vec![], vec![])
    } else {
        switch_to(node, fork_h, &path)?
    };
    node.tree.apply_chosen();
    Ok(TipChange {
        old_tip,
        new_tip: node.tree.active_tip(),
        disconnected,
        connected,
    })
}

/// Connecte la meilleure branche aussi loin que ses blocs sont disponibles. Sans progrès
/// possible alors qu'une meilleure branche existe : `Missing`.
pub fn activate_best_chain(node: &mut LocalNode) -> Result<TipChange, BlockReject> {
    align(node)?;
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
    let worth_it = path.last().is_some_and(|last| {
        if fork_h == active_h {
            true // simple suite de notre chaîne
        } else if node.tree.may_follow(&old_tip) {
            node.tree.beats(last, &old_tip)
        } else {
            // Changement interrompu : revenir au bloc définitif dès qu'il est là, travail ou non.
            node.tree.is_allowed(last)
        }
    });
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
    let mut best = old_tip;
    let mut found = None;
    for tip in node.side_blocks.map.keys() {
        if node.tree.beats(tip, &best) && node.tree.may_follow(tip) {
            if let Some(branch) = available_branch(node, tip) {
                best = *tip;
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
        if !node.side_blocks.contains(&cur) {
            return None;
        }
        path.push(cur);
        cur = node.tree.get(&cur)?.prev_block;
    }
}

/// Premiers blocs manquants (au plus `max`) de la branche `tip`, si elle a plus de travail que
/// la chaîne active sans faire partie de la meilleure chaîne (celle-ci : `missing_blocks`).
/// Seuls les `MAX_SIDE_BLOCKS` premiers blocs après le fork comptent, ce qui tient en mémoire :
/// s'ils ne suffisent pas à dépasser la chaîne active, rien n'est demandé.
pub fn missing_on_branch(node: &LocalNode, tip: &Hash256, max: usize) -> Vec<Hash256> {
    let tree = &node.tree;
    let active = tree.active_tip();
    let Some(height) = tree.height_of(tip) else {
        return vec![];
    };
    if tree.best_hash_at(height) == Some(*tip) || !tree.beats(tip, &active) || !tree.may_follow(tip)
    {
        return vec![];
    }
    let Some(fork) = tree.common_with_active(tip) else {
        return vec![];
    };
    let Some(mut cur) = tree.ancestor(tip, height.min(fork + MAX_SIDE_BLOCKS as u32)) else {
        return vec![];
    };
    if !tree.beats(&cur, &active) {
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

/// Ramène `headers.dat` et la chaîne active de l'arbre à la pointe de l'UTXO, s'ils s'en
/// écartent (changement de chaîne interrompu par une erreur de disque).
fn align(node: &mut LocalNode) -> Result<(), BlockReject> {
    let tip = node.utxo.tip();
    if node.tree.active_tip() == tip && node.headers.tip_hash() == tip {
        return Ok(());
    }
    // L'UTXO d'abord : au redémarrage, des en-têtes en trop sont retirés d'eux-mêmes.
    node.utxo
        .flush()
        .map_err(|e| BlockReject::Storage(format!("utxo : {e}")))?;
    if node.headers.tip_hash() != tip {
        if !HeaderSink::rewind_to(&mut node.headers, &tip) {
            return Err(BlockReject::Storage(
                "headers.dat : pointe de l'UTXO introuvable".into(),
            ));
        }
        node.headers
            .flush()
            .map_err(|e| BlockReject::Storage(format!("headers.dat : {e}")))?;
    }
    node.tree.set_active_tip(&tip);
    let height = node.utxo.height();
    crate::node::set_headers_height(height);
    crate::node::set_utxo_height(height);
    Ok(())
}

/// Ramène UTXO, `headers.dat` et la chaîne active de l'arbre à la hauteur `fork_h`.
fn rewind_to_fork(node: &mut LocalNode, fork_h: u32) -> Result<(), BlockReject> {
    if node.utxo.height() > fork_h {
        let LocalNode {
            utxo,
            blocks,
            undos,
            ..
        } = &mut *node;
        utxo.reorg_to(fork_h, blocks, undos)
            .map_err(BlockReject::Storage)?;
    }
    align(node)
}

/// Passe de la chaîne active à `path` (au-dessus de `fork_h`). Si un bloc de `path` est
/// invalide, il est marqué, l'ancienne chaîne est reconnectée, et `Invalid` est rendu. Dans
/// tous les cas le mempool est revérifié sur la chaîne finale. Rend les blocs retirés (la
/// pointe d'abord) et connectés.
fn switch_to(
    node: &mut LocalNode,
    fork_h: u32,
    path: &[Hash256],
) -> Result<(Vec<Hash256>, Vec<Hash256>), BlockReject> {
    // Les blocs à retirer sont gardés à part avant de toucher à quoi que ce soit : leur
    // hauteur va être réutilisée, et il peut falloir les reconnecter.
    let mut old = Vec::new();
    for h in fork_h + 1..=node.utxo.height() {
        old.push(node.tree.active_hash_at(h).ok_or_else(|| {
            BlockReject::Storage(format!("hauteur {h} absente de la chaîne active"))
        })?);
    }
    if !old.is_empty() {
        let keep: HashSet<Hash256> = old.iter().chain(path).copied().collect();
        for h in fork_h + 1..=node.utxo.height() {
            let b = read_block(node, h)?;
            let LocalNode {
                side_blocks, tree, ..
            } = &mut *node;
            side_blocks
                .insert(b, &|x| keep.contains(x) || wanted(tree, x))
                .map_err(|e| BlockReject::Storage(format!("bloc {h} à garder : {e}")))?;
        }
    }
    let kept = if old.is_empty() {
        Vec::new()
    } else {
        node.mempool.take_ordered()
    };
    let res = connect_path(node, fork_h, path, &old);
    if !old.is_empty() {
        // Réorganisation : les transactions des blocs retirés reviennent au mempool (les plus
        // anciennes d'abord), puis tout son contenu est revérifié sur la nouvelle chaîne
        // (entrées disparues, dépendances changées) : une seule transaction périmée
        // invaliderait les blocs minés ici.
        // Même si une erreur de disque a tout interrompu : la reprise ne connaîtra plus ces
        // blocs. L'UTXO fait foi : la chaîne active de l'arbre peut être en retard sur lui.
        let tip = node.utxo.tip();
        let returned: Vec<Hash256> = (fork_h + 1..)
            .zip(&old)
            .filter(|(h, hash)| node.tree.ancestor(&tip, *h) != Some(**hash))
            .map(|(_, hash)| *hash)
            .collect();
        let LocalNode {
            headers,
            utxo,
            mempool,
            side_blocks,
            ..
        } = &mut *node;
        let height = utxo.height();
        let mtp = HeaderHistory::median_time_past(headers, height);
        let start = std::time::Instant::now();
        'blocks: for hash in &returned {
            let Some(b) = side_blocks.get(hash) else {
                continue;
            };
            for tx in b.txs.into_iter().skip(1) {
                if start.elapsed() > MAX_MEMPOOL_RECHECK {
                    break 'blocks; // le verrou du nœud ne doit pas rester tenu
                }
                let _ = mempool.accept_tx(tx, &mut UtxoReadView(utxo), height, mtp);
            }
        }
        // Celles du mempool sont toutes gardées si leurs entrées existent encore : leurs
        // scripts sont déjà vérifiés.
        for tx in kept {
            let _ = mempool.readmit(tx, &mut UtxoReadView(utxo), height, mtp);
        }
    }
    res?;
    if old.len() >= DEEP_REORG {
        node.undone = Some((old.len(), crate::consensus::now()));
        eprintln!(
            "ATTENTION : {} blocs remplacés par ceux d'une autre chaîne. Voir `monnaie chain`",
            old.len()
        );
    }
    for hash in path {
        node.side_blocks.remove(hash);
    }
    let LocalNode {
        side_blocks, tree, ..
    } = &mut *node;
    side_blocks.prune(&|h| wanted(tree, h));
    old.reverse();
    Ok((old, path.to_vec()))
}

/// Retire les blocs au-dessus de `fork_h` puis connecte `path` ; bloc invalide : il est marqué
/// et `old` est reconnecté. Erreur de disque : le nœud reste sur la dernière pointe atteinte,
/// d'où `retry` repart.
fn connect_path(
    node: &mut LocalNode,
    fork_h: u32,
    path: &[Hash256],
    old: &[Hash256],
) -> Result<(), BlockReject> {
    rewind_to_fork(node, fork_h)?;
    let Err((bad, e)) = connect_all(node, path) else {
        return Ok(());
    };
    let BlockReject::Invalid(reason) = e else {
        return Err(e);
    };
    node.tree.mark_invalid(&bad);
    node.side_blocks.remove(&bad);
    rewind_to_fork(node, fork_h)?;
    connect_all(node, old).map_err(|(_, e)| {
        BlockReject::Storage(format!("restauration de l'ancienne chaîne : {e:?}"))
    })?;
    for h in old {
        node.side_blocks.remove(h);
    }
    Err(BlockReject::Invalid(reason))
}

/// Connecte dans l'ordre des blocs gardés à part ; en erreur, rend aussi le bloc en cause.
fn connect_all(node: &mut LocalNode, path: &[Hash256]) -> Result<(), (Hash256, BlockReject)> {
    for (i, hash) in path.iter().enumerate() {
        let Some(block) = node.side_blocks.get(hash) else {
            // Illisible : oublié, il sera redemandé.
            node.side_blocks.remove(hash);
            return Err((*hash, BlockReject::Storage("bloc gardé illisible".into())));
        };
        let flush = (i + 1) % FLUSH_EVERY == 0 || i + 1 == path.len();
        connect_tip(node, &block, flush).map_err(|e| (*hash, e))?;
    }
    Ok(())
}

/// Connecte `block` au-dessus de la pointe active et l'écrit (bloc, undo, en-tête, UTXO). Sans
/// `flush`, l'écriture sur le disque attend un bloc suivant : un arrêt brutal ramène à la
/// dernière. En cas d'erreur de disque, le bloc est retiré de l'UTXO et des en-têtes.
fn connect_tip(node: &mut LocalNode, block: &Block, flush: bool) -> Result<(), BlockReject> {
    let height = node.utxo.height() + 1;
    let LocalNode {
        headers,
        blocks,
        undos,
        utxo,
        mempool,
        tree,
        local_txs,
        retry_wait,
        ..
    } = node;
    // L'en-tête est déjà dans l'arbre : sa date a été comparée à l'horloge à ce moment-là. La
    // comparer à nouveau déclarerait invalide un bon bloc si l'horloge a reculé depuis.
    check_block_consensus(block, height, headers, block.header.time).map_err(|e| match e {
        crate::consensus::UNREADABLE | crate::randomx::UNAVAILABLE => {
            BlockReject::Storage(e.into())
        }
        e => BlockReject::Invalid(format!("consensus: {e}")),
    })?;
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
    let hash = block.header.hash();
    let mut write = || -> Result<(), String> {
        let text = |e: io::Error| e.to_string();
        blocks.put(height, &block.serialize(true)).map_err(text)?;
        undos.put_undo(height, &undo).map_err(text)?;
        HeaderSink::push(headers, block.header, hash)?;
        if flush {
            blocks.sync().map_err(text)?;
            undos.sync().map_err(text)?;
            headers.flush().map_err(text)?;
            utxo.flush().map_err(text)?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        if let Err(e) = utxo.disconnect_block(block, &undo) {
            eprintln!("retrait du bloc non écrit : {e}");
        }
        if headers.tip_hash() == hash {
            HeaderSink::rewind_to(headers, &block.header.prev_block);
        }
        return Err(BlockReject::Storage(e));
    }
    if flush {
        *retry_wait = None; // le disque fonctionne
    }
    mempool.remove_for_block(block);
    if !local_txs.is_empty() {
        for tx in &block.txs {
            if let Some(l) = local_txs.get_mut(&tx.txid()) {
                l.confirmed = Some((height, hash));
            }
        }
    }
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
        block_after(n, parent, txs, tag, 60)
    }

    /// Comme `block_on`, daté `dt` secondes après son parent.
    pub fn block_after(
        n: &LocalNode,
        parent: &Hash256,
        txs: Vec<Transaction>,
        tag: u8,
        dt: u32,
    ) -> Block {
        let p = *n.tree.get(parent).unwrap();
        let height = n.tree.height_of(parent).unwrap() + 1;
        let mut hist = BranchHistory::new(&n.tree, *parent);
        let bits = crate::consensus::required_bits(&mut hist, height - 1, p.time + dt);
        let mut all = vec![coinbase(height, params::block_subsidy(height), tag)];
        all.extend(txs);
        let mut b = Block {
            header: BlockHeader {
                version: 0x2000_0000,
                prev_block: *parent,
                merkle_root: [0; 32],
                time: p.time + dt,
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn zmq_notifies_only_the_new_active_tip() {
        use crate::zmq::tests::recording;

        let dir = temp_dir("zmq-tip");
        let mut n = open_node(&dir).unwrap();
        let (zmq, next) = recording();
        n.zmq = Some(zmq);

        let first = block_on(&n, &g(), vec![], 1);
        assert!(matches!(
            add_block(&mut n, first.clone()),
            Ok(BlockOutcome::Connected(_))
        ));
        assert_eq!(next(), Some((first.header.hash(), 0)));

        assert!(matches!(
            add_block(&mut n, first),
            Ok(BlockOutcome::Duplicate)
        ));
        let side = block_on(&n, &g(), vec![], 2);
        let side_hash = side.header.hash();
        let mut invalid = side.clone();
        invalid.txs.clear();
        assert!(matches!(
            add_block(&mut n, invalid),
            Err(BlockReject::Invalid(_))
        ));
        assert!(matches!(add_block(&mut n, side), Ok(BlockOutcome::Stored)));
        assert_eq!(next(), None);

        let tip = block_on(&n, &side_hash, vec![], 2);
        let hash = tip.header.hash();
        let Ok(BlockOutcome::Connected(change)) = add_block(&mut n, tip) else {
            panic!("réorganisation attendue");
        };
        assert_eq!(change.connected, [side_hash, hash]);
        assert_eq!(next(), Some((hash, 1)));
        assert_eq!(next(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn zmq_skips_old_sync_tips_and_notifies_on_retry() {
        use crate::zmq::tests::recording;

        let dir = temp_dir("zmq-retry");
        let mut n = open_node(&dir).unwrap();
        let (zmq, next) = recording();
        n.zmq = Some(zmq);

        let first = block_on(&n, &g(), vec![], 1);
        let first_hash = first.header.hash();
        n.tree
            .accept_header(first.header, crate::consensus::now())
            .unwrap();
        let tip = block_on(&n, &first_hash, vec![], 1);
        let hash = tip.header.hash();
        n.tree
            .accept_header(tip.header, crate::consensus::now())
            .unwrap();
        assert!(matches!(
            add_block(&mut n, first),
            Ok(BlockOutcome::Connected(_))
        ));
        assert_eq!(n.tree.best_tip(), hash);
        assert_eq!(next(), None);

        n.side_blocks.insert(tip, &|_| true).unwrap();
        assert_eq!(retry(&mut n).unwrap().new_tip, hash);
        assert_eq!(next(), Some((hash, 0)));
        assert!(retry(&mut n).is_none());
        assert_eq!(next(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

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
                assert_eq!(c.disconnected, vec![a[2], a[1]]);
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
    fn nothing_is_final_while_the_final_block_is_missing() {
        let dir = temp_dir("finalmissing");
        let mut n = open_node(&dir).unwrap();
        let tip = *grow(&mut n, g(), 5, 1).last().unwrap();
        n.tree.restore_final(Some(([7; 32], 100)), None);
        assert_eq!(n.tree.active_final_height(), None);
        assert!(crate::explorer::network(&mut n).unwrap()["final_height"].is_null());
        n.tree.restore_final(Some((tip, 5)), None);
        assert_eq!(n.tree.active_final_height(), Some(5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deep_reorg_is_reported() {
        let dir = temp_dir("undone");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 1, 1).last().unwrap();
        grow(&mut n, base, DEEP_REORG, 1);
        assert!(crate::explorer::network(&mut n).unwrap()["undone"].is_null());
        for b in header_branch(&mut n, base, DEEP_REORG + 1, 2) {
            let _ = add_block(&mut n, b);
        }
        let said = crate::explorer::network(&mut n).unwrap()["undone"].clone();
        assert_eq!(said["blocks"], DEEP_REORG);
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

    /// Branche de `count` blocs au-dessus de `from` : en-têtes connus du nœud, blocs rendus.
    fn header_branch(n: &mut LocalNode, from: Hash256, count: usize, tag: u8) -> Vec<Block> {
        let mut tip = from;
        let mut out = Vec::new();
        for _ in 0..count {
            let b = block_on(n, &tip, vec![], tag);
            tip = b.header.hash();
            n.tree
                .accept_header(b.header, crate::consensus::now())
                .unwrap();
            out.push(b);
        }
        out
    }

    fn spend(txid: Hash256, value: i64, script: Vec<u8>) -> Transaction {
        Transaction {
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
        }
    }

    /// Bloc à l'en-tête valide mais à la coinbase trop grosse.
    fn overpaid_on(n: &LocalNode, parent: &Hash256, tag: u8) -> Block {
        let mut b = block_on(n, parent, vec![], tag);
        b.txs[0].outputs[0].value = 51 * params::COIN;
        b.header.merkle_root = b.compute_merkle_root().0;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        b
    }

    #[test]
    fn deep_fork_is_rejoined() {
        // Le nœud a miné seul bien plus de blocs que le cache n'en garde ; le réseau a une
        // chaîne de plus de travail : il doit la rejoindre, sans retélécharger de bloc.
        let dir = temp_dir("deepfork");
        let mut n = open_node(&dir).unwrap();
        grow(&mut n, g(), 2 * MAX_SIDE_BLOCKS + 10, 1);
        let net = header_branch(&mut n, g(), 2 * MAX_SIDE_BLOCKS + 15, 2);
        let tip = net.last().unwrap().header.hash();
        let by_hash: HashMap<Hash256, Block> =
            net.iter().map(|b| (b.header.hash(), b.clone())).collect();
        let mut served = std::collections::HashSet::new();
        while n.tree.active_tip() != tip {
            let ask = missing_blocks(&n, 16);
            assert!(!ask.is_empty(), "plus rien à demander");
            for h in ask {
                assert!(served.insert(h), "bloc retéléchargé");
                let _ = add_block(&mut n, by_hash[&h].clone());
            }
        }
        assert_consistent(&mut n, &tip, net.len() as u32);
        drop(n);
        let mut n = open_node(&dir).unwrap();
        assert_consistent(&mut n, &tip, net.len() as u32);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocks_waiting_for_a_slow_peer_are_kept() {
        let dir = temp_dir("slowpeer");
        let mut n = open_node(&dir).unwrap();
        let net = header_branch(&mut n, g(), 3 * MAX_SIDE_BLOCKS, 1);
        let by_hash: HashMap<Hash256, Block> =
            net.iter().map(|b| (b.header.hash(), b.clone())).collect();
        let late = net[0].header.hash();
        let mut served = std::collections::HashSet::new();
        loop {
            let ask: Vec<Hash256> = missing_blocks(&n, MAX_MISSING)
                .into_iter()
                .filter(|h| *h != late)
                .collect();
            if ask.is_empty() {
                break;
            }
            for h in ask {
                assert!(served.insert(h), "bloc retéléchargé");
                let _ = add_block(&mut n, by_hash[&h].clone());
            }
        }
        // Avance bornée tant que le premier bloc manque.
        assert!(served.len() <= 2 * MAX_SIDE_BLOCKS, "{}", served.len());
        add_block(&mut n, net[0].clone()).unwrap();
        assert_eq!(n.utxo.height() as usize, served.len() + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_error_during_reorg_is_recovered() {
        for fail_at in 0..3 {
            let dir = temp_dir(&format!("diskerr{fail_at}"));
            let mut n = open_node(&dir).unwrap();
            let a = grow(&mut n, g(), 6, 1);
            let b = header_branch(&mut n, a[2], 5, 2);
            for x in &b[..3] {
                let _ = add_block(&mut n, x.clone());
            }
            n.utxo
                .set_fail_flush_after(fail_at, std::io::Error::other("disque plein"));
            let res = add_block(&mut n, b[3].clone());
            assert!(matches!(res, Err(BlockReject::Storage(_))), "{res:?}");
            // Le disque refonctionne : le bloc suivant termine le changement de chaîne.
            add_block(&mut n, b[4].clone()).unwrap();
            assert_consistent(&mut n, &b[4].header.hash(), 8);
            drop(n);
            let mut n = open_node(&dir).unwrap();
            assert_consistent(&mut n, &b[4].header.hash(), 8);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn disk_error_on_a_new_block_is_recovered() {
        let dir = temp_dir("diskerrtip");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let b = block_on(&n, &a[2], vec![], 1);
        n.utxo
            .set_fail_flush_after(0, std::io::Error::other("disque plein"));
        assert!(matches!(
            add_block(&mut n, b.clone()),
            Err(BlockReject::Storage(_))
        ));
        assert_consistent(&mut n, &a[2], 3);
        // Le même bloc, renvoyé, est connecté.
        assert!(matches!(
            add_block(&mut n, b.clone()),
            Ok(BlockOutcome::Connected(_))
        ));
        assert_consistent(&mut n, &b.header.hash(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_reorg_keeps_the_mempool() {
        let dir = temp_dir("failedreorgpool");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 102, 1);
        let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap())
            .unwrap()
            .txs[0]
            .txid();
        let tx = spend(
            cb,
            49 * params::COIN,
            crate::address::p2wpkh_script(&[5; 20]),
        );
        let txid = tx.txid();
        {
            let LocalNode { mempool, utxo, .. } = &mut n;
            mempool
                .accept_tx(tx.clone(), &mut UtxoReadView(utxo), 102, 0)
                .unwrap();
        }
        // La branche concurrente confirme le paiement, puis contient un bloc invalide.
        let b1 = block_on(&n, &a[100], vec![tx], 2);
        let from = b1.header.hash();
        add_block(&mut n, b1).unwrap();
        let bad = overpaid_on(&n, &from, 2);
        assert!(add_block(&mut n, bad).is_err());
        assert_consistent(&mut n, &a[101], 102);
        assert!(n.mempool.contains(&txid), "le paiement a disparu");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_reorg_leaves_no_stale_tx() {
        let dir = temp_dir("interruptedpool");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 101, 1).last().unwrap();
        let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap())
            .unwrap()
            .txs[0]
            .txid();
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
        let side = header_branch(&mut n, base, 3, 2);
        let _ = add_block(&mut n, side[0].clone()); // pas encore assez de travail
                                                    // Écriture de la nouvelle branche en échec, une fois les anciens blocs retirés.
        n.utxo
            .set_fail_flush_after(1, std::io::Error::other("disque plein"));
        assert!(add_block(&mut n, side[1].clone()).is_err());
        assert_eq!(n.mempool.len(), 0, "l'entrée de l'enfant n'existe plus");
        add_block(&mut n, side[2].clone()).unwrap();
        assert_consistent(&mut n, &side[2].header.hash(), 104);
        assert_eq!(n.mempool.len(), 0, "l'enfant n'a plus d'entrée");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_set_back_does_not_invalidate_known_headers() {
        let dir = temp_dir("clockback");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 2, 1);
        let mut b = block_on(&n, &a[1], vec![], 1);
        let now = crate::consensus::now();
        b.header.time = now + params::MAX_FUTURE_BLOCK_TIME + 3_000;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        // En-tête accepté quand l'horloge avançait d'une heure, corrigée depuis.
        n.tree.accept_header(b.header, now + 3_600).unwrap();
        let res = add_block(&mut n, b.clone());
        assert!(matches!(res, Ok(BlockOutcome::Connected(_))), "{res:?}");
        assert_consistent(&mut n, &b.header.hash(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_reorg_keeps_the_payments_of_removed_blocks() {
        let dir = temp_dir("interruptedpay");
        let mut n = open_node(&dir).unwrap();
        let base = *grow(&mut n, g(), 101, 1).last().unwrap();
        let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap())
            .unwrap()
            .txs[0]
            .txid();
        let pay = spend(
            cb,
            49 * params::COIN,
            crate::address::p2wpkh_script(&[5; 20]),
        );
        let txid = pay.txid();
        let b = block_on(&n, &base, vec![pay], 1);
        add_block(&mut n, b).unwrap();
        let side = header_branch(&mut n, base, 3, 2);
        let _ = add_block(&mut n, side[0].clone());
        n.utxo
            .set_fail_flush_after(1, std::io::Error::other("disque plein"));
        assert!(add_block(&mut n, side[1].clone()).is_err());
        add_block(&mut n, side[2].clone()).unwrap();
        assert_consistent(&mut n, &side[2].header.hash(), 104);
        assert!(n.mempool.contains(&txid), "paiement perdu");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_visitors_transaction_takes_no_local_place() {
        let dir = temp_dir("visitor");
        let mut n = open_node(&dir).unwrap();
        n.solo = false;
        grow(&mut n, g(), 101, 1);
        let first = Block::parse(&n.blocks.get(1).unwrap().unwrap()).unwrap();
        let to = crate::address::p2wpkh_script(&[5; 20]);
        let pay = spend(first.txs[0].txid(), 49 * params::COIN, to);
        let node = std::sync::Arc::new(std::sync::Mutex::new(n));
        let sent = serde_json::json!([crate::mining::to_hex(&pay.serialize(true)), "visitor"]);
        crate::mining::dispatch_rpc("sendrawtransaction", &sent, &node).unwrap();
        let n = node.lock().unwrap();
        assert!(n.mempool.contains(&pay.txid()));
        assert_eq!(n.pending_tx_relay, vec![pay.txid()]);
        assert!(n.local_txs.is_empty());
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_tx_is_followed_after_its_block_is_removed() {
        let dir = temp_dir("localreorg");
        let mut n = open_node(&dir).unwrap();
        n.solo = false;
        let base = *grow(&mut n, g(), 101, 1).last().unwrap();
        let cb = Block::parse(&n.blocks.get(1).unwrap().unwrap())
            .unwrap()
            .txs[0]
            .txid();
        let pay = spend(
            cb,
            49 * params::COIN,
            crate::address::p2wpkh_script(&[5; 20]),
        );
        let txid = pay.txid();
        let node = std::sync::Arc::new(std::sync::Mutex::new(n));
        let hex = crate::mining::to_hex(&pay.serialize(true));
        crate::mining::dispatch_rpc("sendrawtransaction", &serde_json::json!([hex]), &node)
            .unwrap();
        let mut n = node.lock().unwrap();
        let b = block_on(&n, &base, vec![pay], 1);
        add_block(&mut n, b).unwrap();
        assert!(n.local_txids().is_empty(), "confirmée : plus d'annonce");
        for b in header_branch(&mut n, base, 2, 2) {
            let _ = add_block(&mut n, b); // le premier ne suffit pas encore
        }
        assert_eq!(n.utxo.height(), 103);
        // Sortie du mempool pour une raison quelconque : elle y revient.
        n.mempool.take_ordered();
        assert_eq!(n.local_txids(), vec![txid]);
        assert!(n.mempool.contains(&txid));
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_disk_errors_wait_longer_and_longer() {
        let dir = temp_dir("diskretry");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        let b = block_on(&n, &a[2], vec![], 1);
        let full = || std::io::Error::other("disque plein");
        n.utxo.set_fail_flush_after(0, full());
        assert!(add_block(&mut n, b.clone()).is_err());
        n.utxo.set_fail_flush_after(0, full());
        assert!(retry(&mut n).is_none());
        // Le disque refonctionne, mais l'essai suivant attend.
        assert!(retry(&mut n).is_none());
        assert_eq!(n.utxo.height(), 3);
        std::thread::sleep(std::time::Duration::from_millis(2_100));
        assert!(retry(&mut n).is_some());
        assert_consistent(&mut n, &b.header.hash(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_wait_starts_over_once_the_disk_works() {
        let dir = temp_dir("retryreset");
        let mut n = open_node(&dir).unwrap();
        let a = grow(&mut n, g(), 3, 1);
        // Longue panne passée, puis un bloc reçu normalement.
        let past = std::time::Instant::now();
        n.retry_wait = Some((9, past));
        let b = block_on(&n, &a[2], vec![], 1);
        add_block(&mut n, b).unwrap();
        assert!(n.retry_wait.is_none());
        // Ou une reprise qui n'a plus rien à faire.
        n.retry_wait = Some((9, past));
        retry(&mut n);
        assert!(n.retry_wait.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
