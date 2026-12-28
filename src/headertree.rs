//! Arbre des en-têtes connus (toutes branches) et choix de la meilleure chaîne par travail cumulé.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::io;
use std::time::{Duration, Instant};

use crate::consensus::{
    algo, check_header_contextual, find_anchor, find_slow_anchor, Algo, Anchor,
};
use crate::header::{BlockHeader, Hash256};
use crate::params;
use crate::pow::{HeaderHistory, U256};
use crate::randomx;
use crate::store::HeaderSink;
use crate::store::HeaderStore;

/// En-têtes gardés au plus hors de la meilleure chaîne.
pub const MAX_SIDE_HEADERS: usize = 20_000;

/// Racines de sous-arbres invalides gardées au plus (pour refuser leurs descendants).
pub const MAX_INVALID_HEADERS: usize = 1_000;

/// En-têtes du contexte (LWMA, médiane des temps) copiés d'un coup pour une branche.
const CONTEXT: u32 = 64;

/// Travail attendu d'un bloc : `2^256 / (cible + 1)`.
pub fn block_work(bits: u32) -> U256 {
    let target = U256::from_compact(bits);
    if target == U256::ZERO {
        return U256::ZERO;
    }
    // 2^256 / (t + 1) = (2^256 - t - 1) / (t + 1) + 1 = !t / (t + 1) + 1
    let one = U256([1, 0, 0, 0]);
    target.not().div(target.add(one)).add(one)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    New,
    Duplicate,
}

/// `Invalid` et `ParentInvalid` sont des motifs de bannissement ; les autres non
/// (`TimeTooNew` peut devenir valide plus tard, l'horloge d'un pair peut avancer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderReject {
    UnknownParent,
    Invalid(&'static str),
    ParentInvalid,
    TooManySideHeaders,
    TimeTooNew,
    /// Preuve RandomX impossible à calculer ici, faute de mémoire.
    Unverified,
}

/// Travail compté pour choisir une branche. Aucun pour RandomX : ces blocs ne coûtent presque rien,
/// et départageraient deux blocs SHA-256d concurrents en faveur de celui qui en ajoute un.
pub fn header_work(height: u32, h: &BlockHeader) -> U256 {
    match algo(height, h.version) {
        Some(Algo::RandomX) => U256::ZERO,
        _ => block_work(h.bits),
    }
}

/// Les deux feuilles les plus faibles (hash, travail cumulé), la plus faible d'abord.
type WeakestLeaves = [Option<(Hash256, U256)>; 2];

struct Entry {
    header: BlockHeader,
    /// Ancêtre lointain (hauteur `skip_height`) : remontée en O(log n). Toujours présent :
    /// seules des feuilles ou des sous-arbres entiers sont retirés.
    skip: Hash256,
    height: u32,
    work: U256,
    seq: u64,
    invalid: bool,
}

/// Hauteur visée par le pointeur de saut d'un en-tête (même schéma que Bitcoin Core).
fn skip_height(height: u32) -> u32 {
    let clear_lowest = |n: u32| n & n.wrapping_sub(1);
    match height {
        0 | 1 => 0,
        h if h % 2 == 1 => clear_lowest(clear_lowest(h - 1)) + 1,
        h => clear_lowest(h),
    }
}

pub struct HeaderTree {
    entries: HashMap<Hash256, Entry>,
    children: HashMap<Hash256, Vec<Hash256>>,
    best: Hash256,
    /// Chaîne active (celle de l'UTXO), indexée par hauteur ; `active[0]` est le genesis.
    active: Vec<Hash256>,
    /// Meilleure chaîne connue (en-têtes), indexée par hauteur.
    best_chain: Vec<Hash256>,
    next_seq: u64,
    max_side: usize,
    /// Longues branches vérifiées (`HeaderProbe`) en cours de livraison, une par pair.
    grants: HashMap<u64, Grant>,
    /// Racines invalides, de la plus ancienne à la plus récente (descendants retirés).
    invalid_order: VecDeque<Hash256>,
    max_invalid: usize,
    /// Feuilles évinçables les plus faibles, mises en cache jusqu'à la prochaine modification.
    weakest: Option<WeakestLeaves>,
    leaf_scans: usize,
    /// Bloc que la meilleure chaîne doit contenir (voir `finality`).
    last_final: Option<Hash256>,
    /// Sa hauteur, connue même quand son en-tête manque.
    final_height: u32,
    /// Bloc choisi à la main, pas encore sur la chaîne active (en-tête peut-être inconnu).
    chosen: Option<Hash256>,
    /// Dernier avertissement sur une branche refusée.
    refusal_warned: Option<Instant>,
}

/// Bout d'une branche connue.
pub struct ChainTip {
    pub hash: Hash256,
    pub height: u32,
    /// Dernier bloc commun avec la chaîne active.
    pub fork_height: u32,
    pub work: U256,
}

impl HeaderTree {
    /// Arbre réduit au genesis du réseau courant.
    pub fn new_genesis() -> HeaderTree {
        let genesis = BlockHeader::genesis();
        let hash = genesis.hash();
        let mut entries = HashMap::new();
        entries.insert(
            hash,
            Entry {
                header: genesis,
                skip: hash,
                height: 0,
                work: block_work(genesis.bits),
                seq: 0,
                invalid: false,
            },
        );
        HeaderTree {
            entries,
            children: HashMap::new(),
            best: hash,
            active: vec![hash],
            best_chain: vec![hash],
            next_seq: 1,
            max_side: MAX_SIDE_HEADERS,
            grants: HashMap::new(),
            invalid_order: VecDeque::new(),
            max_invalid: MAX_INVALID_HEADERS,
            weakest: None,
            leaf_scans: 0,
            last_final: None,
            final_height: 0,
            chosen: None,
            refusal_warned: None,
        }
    }

    /// Charge la chaîne de `headers.dat` (déjà vérifiée et connectée) comme chaîne active.
    pub fn from_store(store: &mut HeaderStore) -> io::Result<HeaderTree> {
        let mut tree = HeaderTree::new_genesis();
        let mut tip = tree.best;
        for height in 1..=HeaderSink::height(store) {
            let header = store.header_at(height)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("en-tête {height} manquant"),
                )
            })?;
            if header.prev_block != tip {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("en-tête {height} mal chaîné"),
                ));
            }
            tip = tree.insert(header, header_work(height, &header));
            tree.active.push(tip);
        }
        Ok(tree)
    }

    /// Insère sans vérification (parent connu). Renvoie le hash.
    fn insert(&mut self, header: BlockHeader, own_work: U256) -> Hash256 {
        let hash = header.hash();
        let parent = &self.entries[&header.prev_block];
        let (height, work) = (parent.height + 1, parent.work.add(own_work));
        let skip = self
            .ancestor(&header.prev_block, skip_height(height))
            .unwrap_or(header.prev_block);
        self.entries.insert(
            hash,
            Entry {
                header,
                skip,
                height,
                work,
                seq: self.next_seq,
                invalid: false,
            },
        );
        self.next_seq += 1;
        self.weakest = None;
        self.children
            .entry(header.prev_block)
            .or_default()
            .push(hash);
        if self.last_final == Some(hash) {
            self.choose_best(); // il manquait (voir `restore_final`)
        } else if work > self.entries[&self.best].work || header.prev_block == self.best {
            if !self.may_follow(&hash) {
                self.warn_refused(height);
                return hash;
            }
            let extends = header.prev_block == self.best;
            self.best = hash;
            if extends {
                self.best_chain.push(hash);
            } else {
                follow(&self.entries, &mut self.best_chain, hash);
            }
        }
        hash
    }

    /// Bloc sans travail propre (RandomX) : il prolonge son parent, sans le rendre plus lourd.
    fn is_extra(&self, e: &Entry) -> bool {
        let parent = self.entries.get(&e.header.prev_block);
        parent.is_some_and(|p| p.work == e.work)
    }

    /// `a` doit remplacer `b` : plus de travail, ou `b` suivi d'un bloc RandomX.
    pub fn beats(&self, a: &Hash256, b: &Hash256) -> bool {
        let (Some(x), Some(y)) = (self.entries.get(a), self.entries.get(b)) else {
            return false;
        };
        x.work > y.work || x.work == y.work && x.header.prev_block == *b
    }

    /// `tip`, ou le premier bloc RandomX connu qui le suit.
    fn extended(&self, tip: Hash256) -> Hash256 {
        let extra = self.children.get(&tip).into_iter().flatten().filter(|h| {
            let e = &self.entries[*h];
            !e.invalid && self.is_extra(e) && self.may_follow(h)
        });
        extra
            .min_by_key(|h| self.entries[*h].seq)
            .copied()
            .unwrap_or(tip)
    }

    pub fn final_block(&self) -> Option<Hash256> {
        self.last_final
    }

    /// Ce bloc de la chaîne active ne peut plus être remplacé ; `None` si le réseau n'a pas cette règle.
    pub fn is_final(&self, height: u32) -> Option<bool> {
        crate::params::max_split()?;
        Some(
            self.active_final_height()
                .is_some_and(|last| height <= last),
        )
    }

    /// Hauteur du bloc définitif, s'il est dans la chaîne active : il peut manquer encore (bloc de
    /// confiance attendu, données anciennes), et alors rien n'est définitif.
    pub fn active_final_height(&self) -> Option<u32> {
        let last = self.final_block()?;
        self.is_active(&last).then(|| self.final_height())
    }

    pub fn final_height(&self) -> u32 {
        self.final_height
    }

    /// Rend définitif `hash` (connu).
    fn set_final(&mut self, hash: Hash256) {
        self.last_final = Some(hash);
        self.final_height = self.entries[&hash].height;
    }

    /// `hash` est sur la chaîne active.
    pub fn is_active(&self, hash: &Hash256) -> bool {
        self.height_of(hash)
            .is_some_and(|h| self.active_hash_at(h) == Some(*hash))
    }

    /// La branche qui finit à `hash` contient le bloc définitif, s'il y en a un.
    pub fn is_allowed(&self, hash: &Hash256) -> bool {
        let Some(last) = self.last_final else {
            return true;
        };
        self.height_of(&last)
            .is_some_and(|h| self.ancestor(hash, h) == Some(last))
    }

    /// La chaîne peut passer par `hash` : branche permise ou, tant que l'en-tête du bloc définitif
    /// manque (données plus anciennes que lui), branche encore plus basse que lui. Ne suffit pas
    /// pour miner : voir `is_allowed`.
    pub fn may_follow(&self, hash: &Hash256) -> bool {
        match self.last_final {
            Some(f) if !self.entries.contains_key(&f) => {
                self.height_of(hash).is_some_and(|h| h < self.final_height)
            }
            _ => self.is_allowed(hash),
        }
    }

    /// La branche de `hash` écarte le bloc définitif.
    pub fn is_refused(&self, hash: &Hash256) -> bool {
        !self.may_follow(hash) && !self.leads_to_chosen(hash)
    }

    pub fn chosen(&self) -> Option<Hash256> {
        self.chosen
    }

    /// `hash` est le bloc choisi à la main ou un de ses ancêtres.
    pub fn leads_to_chosen(&self, hash: &Hash256) -> bool {
        self.chosen.is_some_and(|c| {
            self.height_of(hash)
                .is_some_and(|h| self.ancestor(&c, h) == Some(*hash))
        })
    }

    /// Remet le bloc définitif (hash, hauteur) et le choix en attente gardés sur le disque. Leurs
    /// en-têtes peuvent manquer : changement de chaîne interrompu, ou données plus anciennes.
    pub fn restore_final(&mut self, last: Option<(Hash256, u32)>, chosen: Option<Hash256>) {
        self.last_final = last.map(|(h, _)| h);
        self.final_height = last.map_or(0, |(_, h)| h);
        self.chosen = chosen;
        self.apply_chosen();
        self.choose_best();
    }

    /// Rend définitif `hash`, de la chaîne active, sans jamais revenir en arrière.
    pub fn raise_final(&mut self, hash: &Hash256) {
        let newer = match self.last_final {
            Some(f) => self.is_active(&f) && self.height_of(&f) < self.height_of(hash),
            None => self.height_of(hash) > Some(0),
        };
        if newer && self.is_active(hash) {
            self.set_final(*hash);
            if !self.is_allowed(&self.best) {
                self.warn_refused(self.entries[&self.best].height);
            }
            self.choose_best();
        }
    }

    /// Choix manuel : la chaîne devra contenir `hash`, même avec moins de travail, dès que ses
    /// blocs sont là (voir `chainstate`). Un bloc de la chaîne active annule un choix en attente,
    /// et devient définitif si aucun ne l'est encore. Faux : bloc inconnu ou invalide.
    pub fn choose(&mut self, hash: &Hash256) -> bool {
        if self.entries.get(hash).is_none_or(|e| e.invalid) {
            return false;
        }
        self.weakest = None;
        if !self.is_active(hash) {
            self.chosen = Some(*hash);
            return true;
        }
        self.chosen = None;
        if self.last_final.is_none_or(|f| !self.is_active(&f)) {
            self.set_final(*hash); // nœud neuf, ou changement interrompu : on reste ici
            self.choose_best();
        }
        true
    }

    /// Le bloc choisi est sur la chaîne active : il devient définitif, sauf si un bloc plus haut de
    /// cette chaîne l'est déjà.
    pub fn apply_chosen(&mut self) {
        let Some(c) = self.chosen.filter(|c| self.is_active(c)) else {
            return;
        };
        self.chosen = None;
        let higher = |f: Hash256| self.is_active(&f) && self.height_of(&f) >= self.height_of(&c);
        if !self.last_final.is_some_and(higher) {
            self.set_final(c);
        }
        self.choose_best();
    }

    /// Autre chaîne connue qui a au moins `min` blocs depuis la séparation : la plus lourde. La
    /// suite de la chaîne active, pas encore téléchargée, n'en est pas une.
    pub fn rival(&self, min: u32) -> Option<ChainTip> {
        let here = self.entries[&self.active_tip()].height;
        let long = |t: &ChainTip| t.fork_height < here && t.height - t.fork_height >= min;
        self.tips(usize::MAX).into_iter().skip(1).find(long)
    }

    /// Bouts des branches connues, la chaîne active puis les autres, par travail décroissant. Une
    /// seule ligne par bloc de séparation : de petites branches ne peuvent pas cacher les autres.
    pub fn tips(&self, max: usize) -> Vec<ChainTip> {
        let active = self.active_tip();
        let mut leaves: Vec<(&Hash256, &Entry)> = self
            .entries
            .iter()
            .filter(|(h, e)| {
                let leaf = self.children.get(*h).is_none_or(|c| c.is_empty());
                **h != active && leaf && !e.invalid
            })
            .collect();
        leaves.sort_unstable_by_key(|(_, e)| Reverse(e.work));
        let mut out = vec![ChainTip {
            hash: active,
            height: self.entries[&active].height,
            fork_height: self.entries[&active].height,
            work: self.entries[&active].work,
        }];
        let mut splits = HashSet::new();
        for (hash, e) in leaves {
            if out.len() >= max {
                break;
            }
            let fork_height = self.common_with_active(hash).unwrap_or(0);
            if splits.insert(self.ancestor(hash, fork_height + 1)) {
                out.push(ChainTip {
                    hash: *hash,
                    height: e.height,
                    fork_height,
                    work: e.work,
                });
            }
        }
        out
    }

    fn warn_refused(&mut self, height: u32) {
        if self
            .last_final
            .is_some_and(|f| !self.entries.contains_key(&f))
        {
            return; // déjà signalé au démarrage
        }
        let recent = |t: Instant| t.elapsed() < Duration::from_secs(600);
        if !self.refusal_warned.is_some_and(recent) {
            self.refusal_warned = Some(Instant::now());
            eprintln!(
                "ATTENTION : une autre chaîne (hauteur {height}) a plus de travail, mais arrive \
                 trop tard : refusée. Attaque, ou réseau coupé en deux trop longtemps. Voir `monnaie chain`"
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_unchecked(&mut self, header: BlockHeader, own_work: U256) -> Hash256 {
        self.insert(header, own_work)
    }

    #[cfg(test)]
    pub(crate) fn set_max_side(&mut self, n: usize) {
        self.max_side = n;
    }

    #[cfg(test)]
    pub(crate) fn set_max_invalid(&mut self, n: usize) {
        self.max_invalid = n;
    }

    #[cfg(test)]
    pub(crate) fn leaf_scans(&self) -> usize {
        self.leaf_scans
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn side_count(&self) -> usize {
        self.entries.len()
            - (self.entries[&self.best].height as usize + 1)
            - self.invalid_order.len()
    }

    /// Retire `hash` de l'arbre (feuille, ou racine dont les descendants sont déjà retirés).
    fn remove_entry(&mut self, hash: &Hash256) {
        if let Some(e) = self.entries.remove(hash) {
            if let Some(kids) = self.children.get_mut(&e.header.prev_block) {
                kids.retain(|k| k != hash);
            }
        }
        self.children.remove(hash);
        self.weakest = None;
    }

    /// Pointe d'une branche accordée : ni elle ni ses ancêtres ne sont évincés.
    fn is_pinned(&self, hash: &Hash256) -> bool {
        self.chosen == Some(*hash) || self.grants.values().any(|g| g.next == *hash)
    }

    /// Travail qui compte pour garder une feuille : aucun si sa branche est refusée, ou pour un bloc
    /// RandomX, facile à produire.
    fn worth(&self, hash: &Hash256, work: U256) -> U256 {
        let extra = self.entries.get(hash).is_some_and(|e| self.is_extra(e));
        if extra || self.is_refused(hash) {
            U256::ZERO
        } else {
            work
        }
    }

    /// Les deux feuilles évinçables les plus faibles, lues dans le cache si l'arbre n'a pas
    /// changé.
    fn weakest_leaves(&mut self) -> WeakestLeaves {
        if let Some(cached) = self.weakest {
            return cached;
        }
        self.leaf_scans += 1;
        let mut found: WeakestLeaves = [None, None];
        for (hash, e) in &self.entries {
            let is_leaf = self.children.get(hash).is_none_or(|c| c.is_empty());
            if !is_leaf || e.invalid || *hash == self.best {
                continue;
            }
            if self.active.get(e.height as usize) == Some(hash) || self.is_pinned(hash) {
                continue;
            }
            let worth = self.worth(hash, e.work);
            let leaf = Some((*hash, worth));
            if found[0].is_none_or(|(_, w)| worth < w) {
                found = [leaf, found[0]];
            } else if found[1].is_none_or(|(_, w)| worth < w) {
                found[1] = leaf;
            }
        }
        self.weakest = Some(found);
        found
    }

    /// Retire la feuille hors meilleure chaîne et hors chaîne active de plus faible travail, si
    /// ce travail est inférieur à `than` ; `keep` (le parent du nouvel en-tête) n'est jamais retiré.
    fn evict_weakest_leaf(&mut self, than: U256, keep: &Hash256) -> bool {
        loop {
            let candidate = self
                .weakest_leaves()
                .into_iter()
                .flatten()
                .find(|(hash, _)| hash != keep);
            if let Some((hash, _)) = candidate.filter(|(_, work)| *work < than) {
                self.remove_entry(&hash);
                return true;
            }
            // Branches livrées en entier mais dépassées depuis : plus rien ne les protège.
            let best = self.best;
            let before = self.grants.len();
            self.grants
                .retain(|_, g| g.delivered < g.count || g.next == best);
            if self.grants.len() == before {
                return false;
            }
            self.weakest = None;
            let before = self.entries.len();
            self.evict_side();
            if self.entries.len() < before {
                return self.entries.contains_key(keep);
            }
        }
    }

    /// Ramène les en-têtes latéraux à `max_side`, les branches de plus faible travail d'abord,
    /// sans toucher à la chaîne active ni aux branches accordées. Un seul parcours de l'arbre.
    fn evict_side(&mut self) {
        if self.side_count() <= self.max_side {
            return;
        }
        let is_leaf =
            |t: &Self, hash: &Hash256| t.children.get(hash).is_none_or(|kids| kids.is_empty());
        let evictable = |t: &Self, hash: &Hash256, e: &Entry| {
            !e.invalid
                && *hash != t.best
                && !t.is_pinned(hash)
                && t.active.get(e.height as usize) != Some(hash)
        };
        let mut leaves: BinaryHeap<Reverse<(U256, Hash256)>> = self
            .entries
            .iter()
            .filter(|(hash, e)| is_leaf(self, hash) && evictable(self, hash, e))
            .map(|(hash, e)| Reverse((self.worth(hash, e.work), *hash)))
            .collect();
        while self.side_count() > self.max_side {
            let Some(Reverse((_, hash))) = leaves.pop() else {
                break;
            };
            let parent = self.entries[&hash].header.prev_block;
            self.remove_entry(&hash);
            if let Some(e) = self.entries.get(&parent) {
                if is_leaf(self, &parent) && evictable(self, &parent, e) {
                    leaves.push(Reverse((self.worth(&parent, e.work), parent)));
                }
            }
        }
    }

    /// Vérifie l'en-tête dans le contexte de sa propre branche puis l'ajoute.
    pub fn accept_header(&mut self, h: BlockHeader, now: u32) -> Result<Accepted, HeaderReject> {
        // Suite de notre chaîne active (bloc miné ici, par exemple) : passe avant toute branche
        // latérale, mais en prend la place, sans agrandir l'arbre.
        let first = h.prev_block == self.active_tip();
        self.accept(h, now, false, first)
    }

    /// Comme `accept_header`, pour un en-tête envoyé par `peer` : la suite de la branche qui lui
    /// a été accordée entre même si l'arbre est plein.
    pub fn accept_header_from(
        &mut self,
        peer: u64,
        h: BlockHeader,
        now: u32,
    ) -> Result<Accepted, HeaderReject> {
        let hash = h.hash();
        let expected = match self.grants.get(&peer) {
            Some(g) if g.next == h.prev_block && g.delivered < g.count => Some(g.allows(&hash)),
            _ => None,
        };
        if expected == Some(false) {
            self.release(peer); // ce n'est pas la branche vérifiée
        }
        let granted = expected == Some(true);
        let res = self.accept(h, now, granted, false);
        if granted && res.is_ok() {
            let g = self.grants.get_mut(&peer).unwrap();
            g.next = hash;
            g.delivered += 1;
            self.weakest = None;
        }
        res
    }

    fn accept(
        &mut self,
        h: BlockHeader,
        now: u32,
        granted: bool,
        first: bool,
    ) -> Result<Accepted, HeaderReject> {
        let hash = h.hash();
        if let Some(e) = self.entries.get(&hash) {
            return if e.invalid {
                Err(HeaderReject::Invalid("known-invalid"))
            } else {
                Ok(Accepted::Duplicate)
            };
        }
        let parent = self
            .entries
            .get(&h.prev_block)
            .ok_or(HeaderReject::UnknownParent)?;
        if parent.invalid {
            return Err(HeaderReject::ParentInvalid);
        }
        let height = parent.height + 1;
        let own_work = header_work(height, &h);
        let work = parent.work.add(own_work);
        let mut hist = BranchHistory::new(self, h.prev_block);
        check_header_contextual(&h, height, &mut hist, now).map_err(|e| match e {
            "time-too-new" => HeaderReject::TimeTooNew,
            randomx::UNAVAILABLE => HeaderReject::Unverified,
            e => HeaderReject::Invalid(e),
        })?;
        let worth = if first {
            U256([u64::MAX; 4])
        } else if own_work == U256::ZERO || self.is_refused(&h.prev_block) {
            U256::ZERO
        } else {
            work
        };
        if !granted
            && h.prev_block != self.best
            && self.side_count() >= self.max_side
            && !self.evict_weakest_leaf(worth, &h.prev_block)
        {
            return Err(HeaderReject::TooManySideHeaders);
        }
        self.insert(h, own_work);
        Ok(Accepted::New)
    }

    /// Commence à suivre, sans la garder, la branche qui prolonge `from` (connu).
    pub fn probe(&self, from: &Hash256) -> Option<HeaderProbe> {
        let e = self.entries.get(from)?;
        let anchor = params::asert_height()
            .filter(|a| e.height + 1 >= *a)
            .and_then(|a| BranchHistory::new(self, *from).asert_anchor(a));
        let slow_anchor = params::asert_height()
            .zip(params::slow_height().filter(|s| e.height + 1 >= *s))
            .and_then(|(a, s)| BranchHistory::new(self, *from).slow_anchor(a, s));
        let seed = randomx::seed_height(e.height + 1);
        let seeds = [seed, seed + randomx::EPOCH]
            .into_iter()
            .filter_map(|h| Some((h, self.ancestor(from, h)?)))
            .collect();
        Some(HeaderProbe {
            seeds,
            anchor,
            slow_anchor,
            start: *from,
            recent: BranchHistory::new(self, *from).recent.into(),
            height: e.height,
            work: e.work,
            tip: *from,
            count: 0,
            checkpoints: Vec::new(),
        })
    }

    /// Si la branche suivie a plus de travail que la meilleure chaîne connue, `peer` peut la
    /// livrer en entier, même si l'arbre est plein. Ce droit remplace son précédent, et ne vaut
    /// que pour cette branche : un pair ne peut ni y mettre d'autres en-têtes, faciles à
    /// produire, ni gêner la branche accordée à un autre.
    pub fn grant(&mut self, peer: u64, probe: &HeaderProbe) -> bool {
        // Une branche refusée se sépare avant le bloc définitif : son point de départ aussi.
        let better = probe.work > self.entries[&self.best].work && !self.is_refused(&probe.start);
        if better && self.entries.contains_key(&probe.start) {
            let mut checkpoints = probe.checkpoints.clone();
            checkpoints.push(probe.tip);
            self.grants.insert(
                peer,
                Grant {
                    next: probe.start,
                    delivered: 0,
                    count: probe.count,
                    checkpoints,
                },
            );
            self.weakest = None;
            self.evict_side(); // reste d'une branche accordée avant et non finie
        }
        better
    }

    /// Fin du droit de `peer` (déconnecté, ou branche différente de celle vérifiée).
    pub fn release(&mut self, peer: u64) {
        if self.grants.remove(&peer).is_some() {
            self.weakest = None;
            self.evict_side();
        }
    }

    pub fn best_tip(&self) -> Hash256 {
        self.best
    }

    pub fn work(&self, hash: &Hash256) -> Option<U256> {
        self.entries.get(hash).map(|e| e.work)
    }

    pub fn height_of(&self, hash: &Hash256) -> Option<u32> {
        self.entries.get(hash).map(|e| e.height)
    }

    pub fn get(&self, hash: &Hash256) -> Option<&BlockHeader> {
        self.entries.get(hash).map(|e| &e.header)
    }

    pub fn is_invalid(&self, hash: &Hash256) -> bool {
        self.entries.get(hash).is_some_and(|e| e.invalid)
    }

    /// Ancêtre de `hash` à la hauteur `height` (≤ hauteur de `hash`).
    pub fn ancestor(&self, hash: &Hash256, height: u32) -> Option<Hash256> {
        let mut cur = *hash;
        let mut e = self.entries.get(&cur)?;
        if height > e.height {
            return None;
        }
        // Raccourci : sur la chaîne active ou la meilleure, l'index donne la réponse.
        if self.active.get(e.height as usize) == Some(&cur) {
            return self.active.get(height as usize).copied();
        }
        if self.best_chain.get(e.height as usize) == Some(&cur) {
            return self.best_chain.get(height as usize).copied();
        }
        while e.height > height {
            let (skip, skip_prev) = (skip_height(e.height), skip_height(e.height - 1));
            let jump =
                skip == height || (skip > height && !(skip_prev + 2 < skip && skip_prev >= height));
            cur = if jump { e.skip } else { e.header.prev_block };
            e = self.entries.get(&cur)?;
            if self.active.get(e.height as usize) == Some(&cur) {
                return self.active.get(height as usize).copied();
            }
        }
        Some(cur)
    }

    /// Hauteur de l'ancêtre commun de `from` et `target`, et hashes de `target` à connecter
    /// au-dessus, dans l'ordre.
    pub fn branch_from(&self, from: &Hash256, target: &Hash256) -> Option<(u32, Vec<Hash256>)> {
        let hf = self.height_of(from)?;
        let ht = self.height_of(target)?;
        let mut a = self.ancestor(from, hf.min(ht))?;
        let mut b = self.ancestor(target, hf.min(ht))?;
        let mut h = hf.min(ht);
        while a != b {
            a = self.entries[&a].header.prev_block;
            b = self.entries[&b].header.prev_block;
            h -= 1;
        }
        let mut path = Vec::with_capacity((ht - h) as usize);
        let mut cur = *target;
        while cur != b {
            path.push(cur);
            cur = self.entries[&cur].header.prev_block;
        }
        path.reverse();
        Some((h, path))
    }

    /// Marque `hash` invalide : ses descendants sont retirés de l'arbre, lui reste (pour refuser
    /// ses enfants) parmi au plus `MAX_INVALID_HEADERS` racines invalides ; puis recalcule la
    /// meilleure pointe. Sans effet sur un bloc de la chaîne active.
    pub fn mark_invalid(&mut self, hash: &Hash256) {
        let Some(e) = self.entries.get(hash) else {
            return;
        };
        if e.invalid || self.active.get(e.height as usize) == Some(hash) {
            return;
        }
        let height = e.height;
        let chosen_too = self
            .chosen
            .is_some_and(|c| self.ancestor(&c, height) == Some(*hash));
        let mut stack: Vec<Hash256> = self.children.remove(hash).unwrap_or_default();
        while let Some(cur) = stack.pop() {
            if let Some(kids) = self.children.remove(&cur) {
                stack.extend(kids);
            }
            self.entries.remove(&cur);
            self.invalid_order.retain(|h| *h != cur);
        }
        self.entries.get_mut(hash).unwrap().invalid = true;
        self.invalid_order.push_back(*hash);
        while self.invalid_order.len() > self.max_invalid {
            let old = self.invalid_order.pop_front().unwrap();
            self.remove_entry(&old);
        }
        if chosen_too {
            self.chosen = None;
            eprintln!("ATTENTION : la chaîne choisie contient un bloc invalide, choix abandonné");
        }
        self.choose_best();
    }

    /// Recalcule la meilleure pointe parmi les branches permises ; à travail égal, la chaîne
    /// active, sinon la première connue.
    fn choose_best(&mut self) {
        self.weakest = None;
        let active = self.active_tip();
        let start = match self.last_final {
            Some(last) if self.entries.contains_key(&last) && !self.is_allowed(&active) => last,
            _ => active,
        };
        let mut best = start;
        for (h, e) in &self.entries {
            let b = &self.entries[&best];
            let first = best != active && e.work == b.work && e.seq < b.seq;
            if !e.invalid && (e.work > b.work || first) && !self.is_extra(e) && self.may_follow(h) {
                best = *h;
            }
        }
        self.best = self.extended(best);
        follow(&self.entries, &mut self.best_chain, self.best);
    }

    /// Déclare `tip` (connu) pointe de la chaîne active.
    pub fn set_active_tip(&mut self, tip: &Hash256) {
        if self.entries.contains_key(tip) {
            follow(&self.entries, &mut self.active, *tip);
            self.weakest = None;
            // À travail égal, la chaîne connectée l'emporte sur des en-têtes sans blocs.
            if *tip != self.best
                && !self.beats(&self.best, tip)
                && self.entries[tip].work == self.entries[&self.best].work
                && self.may_follow(tip)
            {
                self.best = self.extended(*tip);
                follow(&self.entries, &mut self.best_chain, self.best);
            }
        }
    }

    /// Hash de la meilleure chaîne à la hauteur `height`.
    pub fn best_hash_at(&self, height: u32) -> Option<Hash256> {
        self.best_chain.get(height as usize).copied()
    }

    /// Hauteur du dernier ancêtre commun de `tip` et de la chaîne active.
    pub fn common_with_active(&self, tip: &Hash256) -> Option<u32> {
        self.common_with(&self.active, tip)
    }

    /// Hauteur du dernier ancêtre commun de `tip` et de la meilleure chaîne.
    pub fn common_with_best(&self, tip: &Hash256) -> Option<u32> {
        self.common_with(&self.best_chain, tip)
    }

    /// Recherche dichotomique : `chain` et `tip` partagent tout jusqu'à leur fork, rien après.
    fn common_with(&self, chain: &[Hash256], tip: &Hash256) -> Option<u32> {
        let top = self.height_of(tip)?.min(chain.len() as u32 - 1);
        if chain[top as usize] == self.ancestor(tip, top)? {
            return Some(top);
        }
        let (mut same, mut differ) = (0, top);
        while differ - same > 1 {
            let mid = same + (differ - same) / 2;
            if chain[mid as usize] == self.ancestor(tip, mid)? {
                same = mid;
            } else {
                differ = mid;
            }
        }
        Some(same)
    }

    /// Hauteur du dernier bloc commun à la chaîne active et à la meilleure chaîne.
    pub fn fork_point(&self) -> u32 {
        let mut h = self.active.len().min(self.best_chain.len()) - 1;
        while self.active[h] != self.best_chain[h] {
            h -= 1;
        }
        h as u32
    }

    pub fn active_tip(&self) -> Hash256 {
        *self.active.last().unwrap()
    }

    pub fn active_hash_at(&self, height: u32) -> Option<Hash256> {
        self.active.get(height as usize).copied()
    }

    /// Locator de `tip` : 10 derniers blocs, puis pas doublés, jusqu'au genesis.
    pub fn locator(&self, tip: &Hash256) -> Vec<Hash256> {
        let mut out = Vec::new();
        let Some(mut height) = self.height_of(tip) else {
            return vec![self.active[0]];
        };
        let mut cur = *tip;
        let mut step = 1u32;
        loop {
            out.push(cur);
            if height == 0 {
                break;
            }
            if out.len() >= 10 {
                step *= 2;
            }
            height = height.saturating_sub(step);
            cur = self.ancestor(&cur, height).unwrap();
        }
        out
    }

    /// En-têtes de la chaîne active qui suivent le premier hash du locator présent sur
    /// elle (le genesis à défaut), jusqu'à `stop` inclus, au plus `max`.
    pub fn headers_after(
        &self,
        locator: &[Hash256],
        stop: &Hash256,
        max: usize,
    ) -> Vec<BlockHeader> {
        let start = locator
            .iter()
            .find_map(|h| {
                let height = self.height_of(h)?;
                (self.active_hash_at(height) == Some(*h)).then_some(height)
            })
            .unwrap_or(0);
        let mut out = Vec::new();
        for height in start + 1..self.active.len() as u32 {
            if out.len() >= max {
                break;
            }
            let hash = self.active[height as usize];
            out.push(self.entries[&hash].header);
            if hash == *stop {
                break;
            }
        }
        out
    }
}

/// Fait de `chain` (index par hauteur) la chaîne qui mène à `tip` (connu).
fn follow(entries: &HashMap<Hash256, Entry>, chain: &mut Vec<Hash256>, tip: Hash256) {
    let mut path = Vec::new();
    let mut cur = tip;
    loop {
        let h = entries[&cur].height as usize;
        if chain.get(h) == Some(&cur) {
            chain.truncate(h + 1);
            break;
        }
        path.push(cur);
        cur = entries[&cur].header.prev_block;
    }
    chain.extend(path.into_iter().rev());
}

/// Vue d'une branche de l'arbre comme historique d'en-têtes, pour vérifier un en-tête dans le
/// contexte de son propre parent.
pub struct BranchHistory<'a> {
    tree: &'a HeaderTree,
    tip: Hash256,
    tip_height: u32,
    /// Derniers en-têtes de la branche, `recent[0]` à la hauteur `tip_height`.
    recent: Vec<BlockHeader>,
}

impl<'a> BranchHistory<'a> {
    pub fn new(tree: &'a HeaderTree, tip: Hash256) -> BranchHistory<'a> {
        let tip_height = tree.height_of(&tip).unwrap_or(0);
        let mut recent = Vec::with_capacity(CONTEXT as usize);
        let mut cur = tip;
        while let Some(e) = tree.entries.get(&cur) {
            recent.push(e.header);
            if e.height == 0 || recent.len() as u32 >= CONTEXT {
                break;
            }
            cur = e.header.prev_block;
        }
        BranchHistory {
            tree,
            tip,
            tip_height,
            recent,
        }
    }
}

impl HeaderHistory for BranchHistory<'_> {
    fn height(&self) -> u32 {
        self.tip_height
    }

    fn header_at(&mut self, height: u32) -> Option<BlockHeader> {
        if height > self.tip_height {
            return None;
        }
        let back = (self.tip_height - height) as usize;
        if let Some(h) = self.recent.get(back) {
            return Some(*h);
        }
        let hash = self.tree.ancestor(&self.tip, height)?;
        self.tree.get(&hash).copied()
    }
}

/// Branche trop longue pour l'arbre, suivie en ne gardant que le contexte nécessaire à la
/// vérification de ses en-têtes, le temps de connaître son travail total.
pub struct HeaderProbe {
    /// Dernier en-tête de la branche présent dans l'arbre.
    pub start: Hash256,
    pub tip: Hash256,
    /// Derniers en-têtes, `recent[0]` à la hauteur `height`.
    recent: VecDeque<BlockHeader>,
    height: u32,
    work: U256,
    count: usize,
    /// Ancre ASERT de la branche, dès qu'elle est connue : trop loin pour `recent` ensuite.
    anchor: Option<Anchor>,
    slow_anchor: Option<Anchor>,
    /// Graines RandomX (hauteur, hash) de cette branche, trop loin pour `recent`.
    seeds: VecDeque<(u32, Hash256)>,
    /// Hash d'un en-tête sur `CHECK_EVERY`, pour reconnaître la branche à la livraison.
    checkpoints: Vec<Hash256>,
}

const CHECK_EVERY: usize = 64;

/// Droit d'un pair de livrer une longue branche déjà vérifiée.
struct Grant {
    /// Dernier en-tête livré (au début : le point de départ de la branche).
    next: Hash256,
    delivered: usize,
    count: usize,
    /// Ceux du `HeaderProbe`, puis la pointe de la branche.
    checkpoints: Vec<Hash256>,
}

impl Grant {
    /// `hash` peut être le prochain en-tête de la branche vérifiée.
    fn allows(&self, hash: &Hash256) -> bool {
        let n = self.delivered + 1;
        if n == self.count {
            self.checkpoints.last() == Some(hash)
        } else {
            n % CHECK_EVERY != 0 || self.checkpoints.get(n / CHECK_EVERY - 1) == Some(hash)
        }
    }
}

impl HeaderProbe {
    pub fn push(&mut self, h: &BlockHeader, now: u32) -> Result<(), HeaderReject> {
        if h.prev_block != self.tip {
            return Err(HeaderReject::UnknownParent);
        }
        check_header_contextual(h, self.height + 1, self, now).map_err(|e| match e {
            "time-too-new" => HeaderReject::TimeTooNew,
            randomx::UNAVAILABLE => HeaderReject::Unverified,
            e => HeaderReject::Invalid(e),
        })?;
        self.height += 1;
        self.work = self.work.add(header_work(self.height, h));
        self.tip = h.hash();
        self.count += 1;
        if self.count % CHECK_EVERY == 0 {
            self.checkpoints.push(self.tip);
        }
        if self.height.is_multiple_of(randomx::EPOCH) {
            self.seeds.push_back((self.height, self.tip));
            if self.seeds.len() > 2 {
                self.seeds.pop_front();
            }
        }
        self.recent.push_front(*h);
        self.recent.truncate(CONTEXT as usize);
        Ok(())
    }
}

impl HeaderHistory for HeaderProbe {
    fn height(&self) -> u32 {
        self.height
    }

    fn header_at(&mut self, height: u32) -> Option<BlockHeader> {
        let back = self.height.checked_sub(height)?;
        self.recent.get(back as usize).copied()
    }

    fn seed(&mut self, height: u32) -> Option<Hash256> {
        self.seeds.iter().find(|s| s.0 == height).map(|s| s.1)
    }

    fn asert_anchor(&mut self, activation: u32) -> Option<Anchor> {
        if self.anchor.is_none() {
            self.anchor = find_anchor(self, activation);
        }
        self.anchor
    }

    fn slow_anchor(&mut self, activation: u32, slow: u32) -> Option<Anchor> {
        if self.slow_anchor.is_none() {
            self.slow_anchor = find_slow_anchor(self, activation, slow);
        }
        self.slow_anchor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::BlockHeader;
    use crate::pow::U256;

    const NOW: u32 = 2_000_000_000;

    fn g() -> Hash256 {
        BlockHeader::genesis().hash()
    }

    /// En-tête valide au-dessus de `parent` dans l'arbre, marqué `tag` pour distinguer les branches.
    fn child(tree: &HeaderTree, parent: &Hash256, dt: u32, tag: u8) -> BlockHeader {
        let p = tree.get(parent).unwrap();
        let height = tree.height_of(parent).unwrap();
        let mut hist = BranchHistory::new(tree, *parent);
        let mut h = BlockHeader {
            version: 0x2000_0000,
            prev_block: *parent,
            merkle_root: [tag; 32],
            time: p.time + dt,
            bits: crate::consensus::required_bits(&mut hist, height, p.time + dt),
            nonce: 0,
        };
        while !h.check_pow() {
            h.nonce += 1;
        }
        h
    }

    /// Prolonge `from` de `n` en-têtes acceptés ; renvoie leurs hashes.
    fn extend(tree: &mut HeaderTree, from: Hash256, n: usize, tag: u8) -> Vec<Hash256> {
        let mut tip = from;
        let mut out = Vec::new();
        for _ in 0..n {
            let h = child(tree, &tip, 60, tag);
            tip = h.hash();
            assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
            out.push(tip);
        }
        out
    }

    #[test]
    fn block_work_values() {
        assert_eq!(block_work(0x1d00ffff), U256([0x1_0001_0001, 0, 0, 0]));
        assert_eq!(block_work(0x207fffff), U256([2, 0, 0, 0]));
    }

    #[test]
    fn longest_is_not_best() {
        let mut tree = HeaderTree::new_genesis();
        let gw = tree.work(&g()).unwrap();
        let mut tip = g();
        for i in 0..5u32 {
            let mut h = BlockHeader::genesis();
            h.prev_block = tip;
            h.nonce = 100 + i;
            tip = h.hash();
            tree.insert_unchecked(h, U256([2, 0, 0, 0]));
        }
        let mut tip_b = g();
        for i in 0..3u32 {
            let mut h = BlockHeader::genesis();
            h.prev_block = tip_b;
            h.nonce = 200 + i;
            tip_b = h.hash();
            tree.insert_unchecked(h, U256([10, 0, 0, 0]));
        }
        assert_eq!(tree.best_tip(), tip_b);
        assert_eq!(tree.work(&tip_b), Some(gw.add(U256([30, 0, 0, 0]))));
        assert_eq!(tree.height_of(&tip), Some(5));
    }

    #[test]
    fn tie_keeps_first_seen() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 3, 1);
        let b = extend(&mut tree, g(), 3, 2);
        assert_eq!(tree.work(&a[2]), tree.work(&b[2]));
        assert_eq!(tree.best_tip(), a[2]);
        // Un bloc de plus sur B : B gagne.
        let b4 = extend(&mut tree, b[2], 1, 2);
        assert_eq!(tree.best_tip(), b4[0]);
    }

    #[test]
    fn header_with_wrong_bits_rejected() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 12, 1);
        let mut h = child(&tree, &a[11], 60, 1);
        h.bits = 0x2000ffff;
        assert_eq!(
            tree.accept_header(h, NOW),
            Err(HeaderReject::Invalid("bad-diffbits"))
        );
        // Horodatage égal à la médiane des 11 derniers blocs de la branche.
        let mut h = child(&tree, &a[11], 60, 1);
        h.time = tree.get(&a[5]).unwrap().time;
        while !h.check_pow() {
            h.nonce += 1;
        }
        assert_eq!(
            tree.accept_header(h, NOW),
            Err(HeaderReject::Invalid("time-too-old"))
        );
    }

    #[test]
    fn context_is_the_branch_not_the_active_chain() {
        let mut tree = HeaderTree::new_genesis();
        let mut tip = g();
        for _ in 0..12 {
            let h = child(&tree, &tip, 100_000, 1);
            tip = h.hash();
            tree.accept_header(h, NOW).unwrap();
        }
        // Sur la branche A, la médiane dépasse genesis + 500 000 s ; la branche B part du
        // genesis, où un horodatage de genesis + 60 s est valide.
        let b = child(&tree, &g(), 60, 2);
        assert!(b.time < tree.get(&tip).unwrap().time - 500_000);
        assert_eq!(tree.accept_header(b, NOW), Ok(Accepted::New));
    }

    #[test]
    fn descendants_of_invalid_are_excluded() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 3, 1);
        let b = extend(&mut tree, a[0], 4, 2); // b[0] est à la hauteur 2
        assert_eq!(tree.best_tip(), b[3]);
        let h1 = *tree.get(&b[1]).unwrap();
        let h3 = *tree.get(&b[3]).unwrap();
        let after_root = child(&tree, &b[1], 60, 4);
        tree.mark_invalid(&b[1]);
        assert_eq!(tree.best_tip(), a[2]);
        assert_eq!(
            tree.accept_header(after_root, NOW),
            Err(HeaderReject::ParentInvalid)
        );
        assert_eq!(
            tree.accept_header(h1, NOW),
            Err(HeaderReject::Invalid("known-invalid"))
        );
        // Un descendant retiré revient sans son parent : inconnu, pas de bannissement.
        assert_eq!(
            tree.accept_header(h3, NOW),
            Err(HeaderReject::UnknownParent)
        );
        // b[0] reste valide.
        let h = child(&tree, &b[0], 60, 3);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
    }

    #[test]
    fn duplicate_and_unknown_parent() {
        let mut tree = HeaderTree::new_genesis();
        let h = child(&tree, &g(), 60, 1);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::Duplicate));
        let mut orphan = h;
        orphan.prev_block = [9; 32];
        assert_eq!(
            tree.accept_header(orphan, NOW),
            Err(HeaderReject::UnknownParent)
        );
    }

    #[test]
    fn ancestor_follows_skips_on_side_branches() {
        assert_eq!(
            [0, 1, 2, 3, 4, 7, 8, 100].map(skip_height),
            [0, 0, 0, 1, 0, 1, 0, 96]
        );
        let mut t = HeaderTree::new_genesis();
        let genesis = t.active_tip();
        let mut branches = Vec::new();
        for tag in 0..2u8 {
            // La seconde branche part de la hauteur 40 de la première.
            let mut hashes: Vec<Hash256> = match tag {
                0 => vec![genesis],
                _ => {
                    let first: &Vec<Hash256> = &branches[0];
                    first[..=40].to_vec()
                }
            };
            while hashes.len() <= 200 {
                let prev = *hashes.last().unwrap();
                let mut h = *t.get(&prev).unwrap();
                h.prev_block = prev;
                h.merkle_root = [tag; 32];
                h.time += 60;
                t.insert(h, block_work(h.bits));
                hashes.push(h.hash());
            }
            branches.push(hashes);
        }
        for b in &branches {
            for top in [41usize, 150, 200] {
                for h in 0..=top {
                    assert_eq!(t.ancestor(&b[top], h as u32), Some(b[h]));
                }
            }
        }
        assert_eq!(t.common_with_best(&branches[1][200]), Some(40));
        assert_eq!(t.common_with_active(&branches[1][200]), Some(0));
        assert_eq!(t.common_with_best(&branches[0][150]), Some(150));
    }

    #[test]
    fn branch_from_gives_fork_and_path() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 5, 1);
        let b = extend(&mut tree, a[1], 3, 2); // fork à la hauteur 2
        assert_eq!(tree.branch_from(&a[4], &b[2]), Some((2, b.clone())));
        assert_eq!(tree.branch_from(&a[4], &a[4]), Some((5, vec![])));
        assert_eq!(tree.branch_from(&a[1], &a[3]), Some((2, vec![a[2], a[3]])));
        assert_eq!(tree.branch_from(&a[4], &[9; 32]), None);
    }

    #[test]
    fn active_chain_and_headers_after() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 5, 1);
        let b = extend(&mut tree, a[1], 1, 2);
        tree.set_active_tip(&a[4]);
        assert_eq!(tree.active_tip(), a[4]);
        assert_eq!(tree.active_hash_at(3), Some(a[2]));
        let got = tree.headers_after(&[a[2], g()], &[0; 32], 2);
        assert_eq!(
            got.iter().map(|h| h.hash()).collect::<Vec<_>>(),
            vec![a[3], a[4]]
        );
        // Un locator qui commence sur une branche concurrente retombe sur l'ancêtre commun.
        let got = tree.headers_after(&[b[0], a[0], g()], &a[3], 2000);
        assert_eq!(
            got.iter().map(|h| h.hash()).collect::<Vec<_>>(),
            vec![a[1], a[2], a[3]]
        );
        // Bascule sur B.
        tree.set_active_tip(&b[0]);
        assert_eq!(tree.active_hash_at(3), Some(b[0]));
        assert_eq!(tree.active_hash_at(2), Some(a[1]));
        assert_eq!(tree.active_hash_at(4), None);
        let loc = tree.locator(&a[4]);
        assert_eq!(loc.first(), Some(&a[4]));
        assert_eq!(loc.last(), Some(&g()));
    }

    #[test]
    fn header_from_the_future_is_not_bannable() {
        let mut tree = HeaderTree::new_genesis();
        let mut h = child(&tree, &g(), 60, 1);
        h.time = NOW + 3 * 3600;
        while !h.check_pow() {
            h.nonce += 1;
        }
        assert_eq!(tree.accept_header(h, NOW), Err(HeaderReject::TimeTooNew));
        assert_eq!(tree.accept_header(h, NOW + 3 * 3600), Ok(Accepted::New));
    }

    #[test]
    fn side_headers_bounded() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 4, 1);
        tree.set_active_tip(&a[0]);
        let b = extend(&mut tree, g(), 3, 2);
        let h = child(&tree, &g(), 60, 3);
        assert_eq!(
            tree.accept_header(h, NOW),
            Err(HeaderReject::TooManySideHeaders)
        );
        // Une branche de plus de travail que la feuille la plus faible la remplace.
        let h = child(&tree, &a[2], 60, 4);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
        assert!(tree.get(&b[2]).is_none());
        assert!(tree.get(&b[1]).is_some());
        // Les en-têtes invalides ne comptent pas dans la limite.
        tree.mark_invalid(&b[0]);
        let h = child(&tree, &g(), 60, 5);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
        // Prolonger la meilleure chaîne reste toujours possible.
        let best = tree.best_tip();
        let h = child(&tree, &best, 60, 1);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
    }

    #[test]
    fn invalid_subtree_pruned_and_bounded() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_invalid(2);
        let a = extend(&mut tree, g(), 2, 1);
        let b = extend(&mut tree, g(), 4, 2);
        tree.mark_invalid(&b[1]);
        // Seule la racine invalide reste (pour refuser ses enfants) ; ses descendants partent.
        assert!(tree.is_invalid(&b[1]));
        assert!(tree.get(&b[2]).is_none() && tree.get(&b[3]).is_none());
        assert_eq!(tree.best_tip(), a[1]);
        let c = extend(&mut tree, g(), 1, 3);
        let d = extend(&mut tree, g(), 1, 4);
        tree.mark_invalid(&c[0]);
        tree.mark_invalid(&d[0]);
        // Au-delà de 2 racines invalides, la plus ancienne est oubliée.
        assert!(tree.get(&b[1]).is_none());
        assert!(tree.is_invalid(&c[0]) && tree.is_invalid(&d[0]));
    }

    #[test]
    fn extending_the_weakest_leaf_evicts_another() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(2);
        extend(&mut tree, g(), 4, 1);
        let b = extend(&mut tree, g(), 1, 2);
        let c = extend(&mut tree, g(), 1, 3);
        let (weakest, _) = tree.weakest_leaves()[0].unwrap();
        let other = if weakest == b[0] { c[0] } else { b[0] };
        let h = child(&tree, &weakest, 60, 4);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
        assert!(tree.get(&other).is_none());
        assert!(tree.get(&weakest).is_some());
    }

    #[test]
    fn repeated_rejection_does_not_rescan() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 4, 1);
        tree.set_active_tip(&a[3]);
        extend(&mut tree, g(), 3, 2);
        let h = child(&tree, &g(), 60, 3);
        for _ in 0..3 {
            assert_eq!(
                tree.accept_header(h, NOW),
                Err(HeaderReject::TooManySideHeaders)
            );
        }
        assert_eq!(tree.leaf_scans(), 1);
    }

    #[test]
    fn best_chain_index_follows_best() {
        let mut tree = HeaderTree::new_genesis();
        let a = extend(&mut tree, g(), 3, 1);
        let b = extend(&mut tree, a[0], 4, 2);
        assert_eq!(tree.best_hash_at(2), Some(b[0]));
        assert_eq!(tree.best_hash_at(5), Some(b[3]));
        assert_eq!(tree.best_hash_at(6), None);
        assert_eq!(tree.fork_point(), 0);
        tree.set_active_tip(&a[2]);
        assert_eq!(tree.fork_point(), 1);
        tree.mark_invalid(&b[1]);
        assert_eq!(tree.best_hash_at(3), Some(a[2]));
        assert_eq!(tree.best_hash_at(4), None);
        assert_eq!(tree.fork_point(), 3);
    }

    #[test]
    fn from_store_loads_active_chain() {
        use crate::store::HeaderSink;
        use crate::store::HeaderStore;
        let dir = std::env::temp_dir().join(format!("monnaie-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut scratch = HeaderTree::new_genesis();
        let a = extend(&mut scratch, g(), 4, 1);
        let mut store = HeaderStore::open(&dir.join("headers.dat")).unwrap();
        for h in &a {
            store.push(*scratch.get(h).unwrap(), *h).unwrap();
        }
        let tree = HeaderTree::from_store(&mut store).unwrap();
        assert_eq!(tree.best_tip(), a[3]);
        assert_eq!(tree.active_tip(), a[3]);
        assert_eq!(tree.height_of(&a[3]), Some(4));
        assert_eq!(tree.work(&a[3]), scratch.work(&a[3]));
        let _ = params::chain();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn allowed_branch_gets_room_on_top_of_what_is_taken() {
        // L'arbre dépasse déjà sa limite : l'ancienne meilleure chaîne, longue, est devenue une
        // branche latérale. Elle reprend l'avantage : ses en-têtes doivent pouvoir entrer.
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 10, 1);
        let mut probe = tree.probe(&g()).unwrap();
        let mut other = HeaderTree::new_genesis();
        for h in extend(&mut other, g(), 11, 2) {
            probe.push(other.get(&h).unwrap(), NOW).unwrap();
        }
        assert!(tree.grant(1, &probe));
        for h in 1..=11 {
            let hash = other.best_hash_at(h).unwrap();
            let header = *other.get(&hash).unwrap();
            tree.accept_header_from(1, header, NOW).unwrap();
        }
        assert_eq!(tree.best_tip(), other.best_tip());
        // La première chaîne repart, de deux blocs.
        let mut longer = HeaderTree::new_genesis();
        for h in &a {
            longer.accept_header(*tree.get(h).unwrap(), NOW).unwrap();
        }
        let more = extend(&mut longer, a[9], 2, 1);
        let mut probe = tree.probe(&a[9]).unwrap();
        for h in &more {
            probe.push(longer.get(h).unwrap(), NOW).unwrap();
        }
        assert!(tree.grant(1, &probe));
        for h in &more {
            let header = *longer.get(h).unwrap();
            assert_eq!(tree.accept_header_from(1, header, NOW), Ok(Accepted::New));
        }
        assert_eq!(tree.best_tip(), more[1]);
    }

    #[test]
    fn same_probe_shown_again_does_not_grow_the_tree() {
        // Une branche plus longue, calculée une fois mais jamais livrée ; à la place, le pair
        // remplit l'espace accordé d'en-têtes sans valeur, puis montre à nouveau la branche.
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 6, 1);
        tree.set_active_tip(&a[5]);
        let mut other = HeaderTree::new_genesis();
        let b = extend(&mut other, g(), 7, 2);
        let mut tag = 10;
        for _ in 0..8 {
            let mut probe = tree.probe(&g()).unwrap();
            for h in &b {
                probe.push(other.get(h).unwrap(), NOW).unwrap();
            }
            assert!(tree.grant(1, &probe));
            loop {
                let h = child(&tree, &g(), 60, tag);
                tag += 1;
                if tree.accept_header_from(1, h, NOW).is_err() {
                    break;
                }
            }
            assert!(tree.side_count() <= 3 + 7, "{}", tree.side_count());
        }
        assert_eq!(tree.best_tip(), a[5]);
        // Livrée après une nouvelle vérification (un en-tête refusé la déclenche), la branche
        // trouve sa place.
        let mut probe = tree.probe(&g()).unwrap();
        for h in &b {
            probe.push(other.get(h).unwrap(), NOW).unwrap();
        }
        assert!(tree.grant(1, &probe));
        for h in &b {
            tree.accept_header_from(1, *other.get(h).unwrap(), NOW)
                .unwrap();
        }
        assert_eq!(tree.best_tip(), b[6]);
    }

    /// Branche de `n` en-têtes depuis le genesis, et sa vérification faite dans `tree`.
    fn probed(tree: &HeaderTree, n: usize, tag: u8) -> (Vec<BlockHeader>, HeaderProbe) {
        let mut other = HeaderTree::new_genesis();
        let mut probe = tree.probe(&g()).unwrap();
        let hs: Vec<BlockHeader> = extend(&mut other, g(), n, tag)
            .iter()
            .map(|h| *other.get(h).unwrap())
            .collect();
        for h in &hs {
            probe.push(h, NOW).unwrap();
        }
        (hs, probe)
    }

    #[test]
    fn peers_do_not_disturb_each_others_long_branch() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        extend(&mut tree, g(), 6, 1);
        let (good, good_probe) = probed(&tree, 9, 2);
        let (bad, bad_probe) = probed(&tree, 7, 3);
        assert!(tree.grant(1, &good_probe));
        // À chaque en-tête livré par le premier pair, le second montre sa propre branche.
        for h in &good {
            assert!(tree.accept_header_from(1, *h, NOW).is_ok());
            if tree.grant(2, &bad_probe) {
                let _ = tree.accept_header_from(2, bad[0], NOW);
            }
        }
        assert_eq!(tree.best_tip(), good[8].hash());
    }

    #[test]
    fn grant_only_covers_the_verified_branch() {
        // Une fois le droit obtenu, le pair livre une autre branche, sans valeur.
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 200, 1);
        for tag in 10..14 {
            let (_, probe) = probed(&tree, 201, 2);
            assert!(tree.grant(1, &probe));
            let (junk, _) = probed(&tree, 100, tag);
            let taken = junk
                .iter()
                .take_while(|h| tree.accept_header_from(1, **h, NOW).is_ok())
                .count();
            assert!(taken < CHECK_EVERY, "{taken}");
            assert!(tree.side_count() <= 3, "{}", tree.side_count());
        }
        assert_eq!(tree.best_tip(), a[199]);
        // Pair parti en pleine livraison : la place est rendue.
        let (hs, probe) = probed(&tree, 201, 2);
        assert!(tree.grant(1, &probe));
        for h in &hs[..150] {
            tree.accept_header_from(1, *h, NOW).unwrap();
        }
        tree.release(1);
        assert!(tree.side_count() <= 3, "{}", tree.side_count());
    }

    #[test]
    fn delivered_branch_that_lost_does_not_fill_the_tree_forever() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 6, 1);
        tree.set_active_tip(&a[5]);
        let (b, probe) = probed(&tree, 9, 2);
        assert!(tree.grant(1, &probe));
        for h in &b {
            tree.accept_header_from(1, *h, NOW).unwrap();
        }
        // Une troisième branche passe devant ; le pair reste connecté.
        let (c, probe) = probed(&tree, 11, 3);
        assert!(tree.grant(2, &probe));
        for h in &c {
            tree.accept_header_from(2, *h, NOW).unwrap();
        }
        assert_eq!(tree.best_tip(), c[10].hash());
        // Le bloc miné ici, sur la chaîne active, entre toujours.
        let mine = child(&tree, &a[5], 60, 9);
        assert_eq!(tree.accept_header(mine, NOW), Ok(Accepted::New));
        // Un en-tête ordinaire de plus de travail que la branche perdante aussi.
        let h = child(&tree, &c[9].hash(), 60, 4);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
    }

    #[test]
    fn child_of_the_weakest_leaf_does_not_rescan() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        extend(&mut tree, g(), 8, 1);
        let weak = extend(&mut tree, g(), 1, 2);
        extend(&mut tree, g(), 2, 3);
        let h = child(&tree, &weak[0], 60, 4);
        // Même travail que l'autre feuille : refusé, à chaque fois.
        for _ in 0..5 {
            assert_eq!(
                tree.accept_header(h, NOW),
                Err(HeaderReject::TooManySideHeaders)
            );
        }
        assert_eq!(tree.leaf_scans(), 1);
    }

    #[test]
    fn children_of_the_active_tip_stay_bounded() {
        // Nœud neuf : la chaîne active est au genesis, où la preuve de travail est facile.
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        extend(&mut tree, g(), 4, 1);
        for tag in 10..30 {
            let h = child(&tree, &g(), 60, tag);
            assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
            assert!(tree.side_count() <= 3);
        }
    }

    #[test]
    fn side_headers_bounded_again_after_a_finished_grant() {
        let mut tree = HeaderTree::new_genesis();
        tree.set_max_side(3);
        let a = extend(&mut tree, g(), 6, 1);
        tree.set_active_tip(&a[5]);
        for (peer, count) in [(1u64, 9), (2, 11)] {
            let (b, probe) = probed(&tree, count, 1 + peer as u8);
            assert!(tree.grant(peer, &probe));
            for h in &b {
                tree.accept_header_from(peer, *h, NOW).unwrap();
            }
        }
        // La branche du pair 1 est dépassée ; un en-tête latéral de plus la fait lâcher.
        let best = tree.best_tip();
        let parent = tree.get(&best).unwrap().prev_block;
        let h = child(&tree, &parent, 60, 7);
        assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New));
        // Notre chaîne active (6), dépassée elle aussi, reste ; de la branche 1, plus rien.
        assert!(tree.side_count() <= 6 + 3, "{}", tree.side_count());
    }

    #[test]
    fn heavier_sha_branch_wins_over_randomx() {
        // Dix blocs RandomX de plus ne valent pas un bloc SHA-256d de plus.
        params::TEST_CPU.with(|c| c.set(Some((4, 0x207f_ffff))));
        params::TEST_HARD.with(|c| c.set(Some((3, 0x1f7f_ffff))));
        let mut tree = HeaderTree::new_genesis();
        let mut tip = g();
        for i in 0..23 {
            let work = if i % 2 == 0 {
                block_work(0x1f7f_ffff)
            } else {
                U256::ZERO
            };
            let h = child(&tree, &tip, 60, 1);
            tip = tree.insert_unchecked(h, work);
        }
        let mixed = tip; // 12 blocs SHA-256d et 11 RandomX
        assert_eq!(tree.best_tip(), mixed);
        tip = g();
        for i in 0..13 {
            let h = child(&tree, &tip, 60, 2);
            tip = tree.insert_unchecked(h, block_work(0x1f7f_ffff));
            assert_eq!(tree.best_tip() == tip, i == 12, "{i}");
        }
    }

    /// Bloc RandomX au-dessus de `parent`.
    fn cpu_child(tree: &HeaderTree, parent: &Hash256, tag: u8) -> BlockHeader {
        let p = *tree.get(parent).unwrap();
        let height = tree.height_of(parent).unwrap() + 1;
        let time = p.time + 60;
        let mut hist = BranchHistory::new(tree, *parent);
        let bits = crate::consensus::required_bits_of(&mut hist, height - 1, time, Algo::RandomX);
        let mut h = BlockHeader {
            version: 0x2000_0200,
            prev_block: *parent,
            merkle_root: [tag; 32],
            time,
            bits: bits.unwrap().0,
            nonce: 0,
        };
        while randomx::check(&h, &g()) != Ok(true) {
            h.nonce += 1;
        }
        h
    }

    #[test]
    fn a_randomx_block_never_settles_a_tie() {
        params::TEST_CPU.with(|c| c.set(Some((3, 0x207f_ffff))));
        let mut tree = HeaderTree::new_genesis();
        let base = extend(&mut tree, g(), 3, 1)[2];
        tree.set_active_tip(&base);
        let add = |t: &mut HeaderTree, h: BlockHeader| {
            t.accept_header_from(7, h, NOW).unwrap();
            h.hash()
        };
        let ours = child(&tree, &base, 60, 1);
        let ours = add(&mut tree, ours);
        tree.set_active_tip(&ours);
        // Un concurrent caché, publié avec un bloc RandomX : il ne passe pas devant.
        let theirs = child(&tree, &base, 60, 2);
        let theirs = add(&mut tree, theirs);
        let h = cpu_child(&tree, &theirs, 2);
        let trick = add(&mut tree, h);
        assert_eq!(tree.best_tip(), ours);
        assert_eq!(tree.work(&trick), tree.work(&ours));
        assert!(!tree.beats(&trick, &ours) && tree.beats(&trick, &theirs));
        // Le nôtre se prolonge normalement ; un second bloc RandomX au même endroit n'y change rien.
        let h = cpu_child(&tree, &ours, 1);
        let extra = add(&mut tree, h);
        assert_eq!(tree.best_tip(), extra);
        let h = cpu_child(&tree, &ours, 3);
        let other = add(&mut tree, h);
        assert_eq!(tree.best_tip(), extra);
        // Se dire encore sur le parent (connexion bloc par bloc) ne fait pas oublier la suite.
        tree.set_active_tip(&ours);
        assert_eq!(tree.best_tip(), extra);
        tree.choose_best();
        assert_eq!(tree.best_tip(), extra);
        // Bloc refusé : l'autre bloc RandomX prend sa place.
        tree.mark_invalid(&extra);
        assert_eq!(tree.best_tip(), other);
        tree.set_active_tip(&other);
        // Seul un bloc SHA-256d de plus change la chaîne.
        let more = child(&tree, &trick, 60, 2);
        let more = add(&mut tree, more);
        assert_eq!(tree.best_tip(), more);
    }

    #[test]
    fn a_probe_knows_its_seed() {
        // Sonde lancée au bloc 10, puis 2 200 blocs : la graine du bloc 2 113 est le bloc 2 048,
        // connu de la sonde seule.
        let mut tree = HeaderTree::new_genesis();
        let start = extend(&mut tree, g(), 10, 1)[9];
        let mut probe = tree.probe(&start).unwrap();
        for _ in 0..2_200 {
            let from = probe.recent[0];
            let time = from.time + 60;
            let height = probe.height;
            let bits = crate::consensus::required_bits(&mut probe, height, time);
            let mut h = BlockHeader {
                prev_block: probe.tip,
                time,
                bits,
                ..from
            };
            while !h.check_pow() {
                h.nonce += 1;
            }
            probe.push(&h, time).unwrap();
            tree.accept_header(h, time).unwrap();
        }
        for height in [0, 2_048] {
            let want = tree.ancestor(&probe.tip, height);
            assert_eq!(
                (probe.seed(height), want.is_some()),
                (want, true),
                "{height}"
            );
        }
        // Une sonde lancée plus loin les connaît aussi
        let mut later = tree.probe(&probe.tip).unwrap();
        assert_eq!(later.seed(2_048), probe.seed(2_048));
    }

    #[test]
    fn long_branch_checked_across_and_after_the_asert_activation() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(80)));
        params::TEST_SLOW_HEIGHT.with(|c| c.set(Some(170)));
        let mut tree = HeaderTree::new_genesis();
        // Espacements variés, avec de longs trous (secours) avant et après l'activation.
        let mut tip = g();
        let mut all = Vec::new();
        for i in 0..260u32 {
            let dt = match i % 50 {
                49 if i > 170 => 200_000,
                49 => 9_000,
                r if i > 170 => 20_000 + 200 * r,
                r => 20 + r,
            };
            let h = child(&tree, &tip, dt, 1);
            tip = h.hash();
            assert_eq!(tree.accept_header(h, NOW), Ok(Accepted::New), "{i}");
            all.push(h);
        }
        // Les mêmes en-têtes, suivis sans l'arbre, depuis avant, sur et après l'activation.
        for from in [0usize, 78, 79, 80, 150, 168, 169, 170, 200, 250] {
            let mut short = HeaderTree::new_genesis();
            for h in &all[..from] {
                short.accept_header(*h, NOW).unwrap();
            }
            let start = if from == 0 { g() } else { all[from - 1].hash() };
            let mut probe = short.probe(&start).unwrap();
            for h in &all[from..] {
                assert_eq!(probe.push(h, NOW), Ok(()));
            }
        }
    }
}
