//! Protection contre une chaîne publiée tard : un bloc de la chaîne active
//! devient définitif quand ce nœud l'a depuis `params::max_split()` secondes. Une branche qui ne
//! le contient pas est alors refusée, quel que soit son travail. Ce n'est pas une règle de
//! validité : chaque nœud se fie à ce qu'il a vu, jamais aux dates des blocs.
//!
//! Seul compte le temps passé bien relié (`Protocol::well_connected`) : un nœud isolé ne fige
//! rien, et rejoint les autres à son retour. Un nœud neuf qui connaît deux longues chaînes ne fige
//! rien non plus : il n'a rien vu en direct, son utilisateur doit vérifier. Ce temps et l'arrivée des blocs récents sont gardés au redémarrage.
//!
//! Au rythme lent, il faut aussi `Pace::final_depth` blocs au-dessus : sans blocs pendant 2 h, deux
//! nœuds qui ont un dernier bloc différent figeraient sinon chacun le leur.
//!
//! `choosechain` passe outre, à la main : le nœud garde sa chaîne, et mine dessus, jusqu'à avoir
//! tous les blocs de la chaîne choisie.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::header::{internal_to_hex, Hash256};
use crate::headertree::HeaderTree;

/// Temps compté au plus entre deux passages.
const MAX_STEP: Duration = Duration::from_secs(60);
/// Heures d'arrivée écrites au plus à ce rythme : un arrêt brutal n'en perd pas plus.
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// Rappel au plus à ce rythme tant que le bloc définitif manque.
const REMIND_EVERY: Duration = Duration::from_secs(600);
/// Une autre chaîne de cette longueur n'est pas un simple bloc orphelin.
const RIVAL_BLOCKS: u32 = 10;
/// La recherche parcourt tout l'arbre : au plus à ce rythme.
const RIVAL_EVERY: Duration = Duration::from_secs(30);

pub struct Finality {
    file: PathBuf,
    /// Temps passé avec un pair connecté, tous démarrages confondus.
    clock: Duration,
    last: Option<Instant>,
    /// Pointes actives vues (hash, `clock` à ce moment), de la plus ancienne à la plus récente.
    seen: VecDeque<(Hash256, Duration)>,
    /// Bloc définitif et choix en attente écrits dans `file`.
    saved: (Option<Hash256>, Option<Hash256>),
    last_save: Option<Instant>,
    write_failed: bool,
    last_reminder: Option<Instant>,
    /// Nœud sans bloc définitif qui connaît une autre longue chaîne, et dernière recherche.
    doubt: bool,
    last_doubt: Option<Instant>,
    /// Appelé par `choosechain` entre l'écriture du choix et le changement de chaîne.
    #[cfg(test)]
    pub(crate) before_switch: Option<Box<dyn Fn() + Send>>,
}

impl Finality {
    /// Reprend dans `dir` le bloc définitif, le choix pas encore appliqué et les heures d'arrivée.
    pub fn open(dir: &Path, tree: &mut HeaderTree) -> Finality {
        let mut f = Finality {
            file: dir.join("final"),
            clock: Duration::ZERO,
            last: None,
            seen: VecDeque::new(),
            saved: (None, None),
            last_save: None,
            write_failed: false,
            last_reminder: None,
            doubt: false,
            last_doubt: None,
            #[cfg(test)]
            before_switch: None,
        };
        if crate::params::max_split().is_none() {
            return f;
        }
        let mut height = 0;
        match std::fs::read_to_string(&f.file) {
            Ok(text) => {
                if let Some(h) = f.parse(&text) {
                    height = h;
                } else {
                    eprintln!(
                        "ATTENTION : {} illisible, plus aucun bloc n'est définitif",
                        f.file.display()
                    );
                    f.clock = Duration::ZERO;
                    f.seen.clear();
                    f.saved = (None, None);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!(
                "ATTENTION : {} : {e}, plus aucun bloc n'est définitif",
                f.file.display()
            ),
        }
        f.seen.retain(|(h, _)| tree.is_active(h));
        for (_, at) in &mut f.seen {
            *at = (*at).min(f.clock);
        }
        tree.restore_final(f.saved.0.map(|h| (h, height)), f.saved.1);
        if let Some(h) = f.saved.1 {
            eprintln!("chaîne choisie en attente : {}", internal_to_hex(&h));
        }
        f
    }

    /// Une ligne par donnée ; la dernière, `end`, montre que le fichier est entier. Rend la hauteur
    /// du bloc définitif (0 sans lui).
    fn parse(&mut self, text: &str) -> Option<u32> {
        let mut ended = false;
        let mut height = 0;
        for line in text.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                ["final", h, at] => {
                    self.saved.0 = Some(parse_hash(h)?);
                    height = at.parse().ok()?;
                }
                ["chosen", h] => self.saved.1 = Some(parse_hash(h)?),
                ["clock", s] => self.clock = Duration::from_secs(s.parse().ok()?),
                ["seen", h, s] => {
                    let at = Duration::from_secs(s.parse().ok()?);
                    self.seen.push_back((parse_hash(h)?, at));
                }
                ["end"] => ended = true,
                _ => return None,
            }
        }
        ended.then_some(height)
    }

    /// À appeler régulièrement ; `connected` : au moins un pair est là.
    pub fn tick(&mut self, tree: &mut HeaderTree, now: Instant, connected: bool) {
        let Some(max) = crate::params::max_split() else {
            return;
        };
        let step = self
            .last
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        self.last = Some(now);
        self.look_for_rival(tree, now);
        if connected && !self.doubt {
            self.clock = self.clock.saturating_add(step.min(MAX_STEP));
        }
        while self.seen.back().is_some_and(|(h, _)| !tree.is_active(h)) {
            self.seen.pop_back();
        }
        let tip = tree.active_tip();
        if self.seen.back().is_none_or(|(h, _)| *h != tip) {
            // Arrivés au même moment (nœud isolé, par exemple) : seul le dernier compte.
            if self.seen.back().is_some_and(|(_, at)| *at == self.clock) {
                self.seen.pop_back();
            }
            self.seen.push_back((tip, self.clock));
        }
        let clock = self.clock;
        let old = |(_, at): &&(Hash256, Duration)| {
            clock.saturating_sub(*at) > Duration::from_secs(max as u64)
        };
        let top = tree.height_of(&tip).unwrap_or(0);
        let deep = top.saturating_sub(crate::params::pace(top).final_depth);
        let height = |(hash, _): &(Hash256, Duration)| tree.height_of(hash).unwrap_or(0);
        // Les blocs encore remplaçables restent connus, même anciens : la chaîne peut y revenir.
        while self
            .seen
            .get(1)
            .filter(old)
            .is_some_and(|e| height(e) <= deep)
        {
            self.seen.pop_front();
        }
        let last = self.seen.iter().take_while(old).last().map(height);
        if let Some(hash) = last.and_then(|h| tree.active_hash_at(h.min(deep))) {
            tree.raise_final(&hash);
        }
        self.remind(tree, now);
        let state = (tree.final_block(), tree.chosen());
        let due = self
            .last_save
            .is_none_or(|t| now.saturating_duration_since(t) >= SAVE_EVERY);
        // Après un échec, nouvel essai au rythme normal.
        if (state != self.saved && !self.write_failed) || due {
            self.last_save = Some(now);
            if let Err(e) = self.save(tree) {
                eprintln!("{} : {e}", self.file.display());
            }
        }
    }

    pub fn in_doubt(&self, tree: &HeaderTree) -> bool {
        self.doubt && tree.final_block().is_none()
    }

    /// Une chaîne de peu de travail suffit exprès : après le passage d'une ferme, la bonne chaîne en a
    /// bien moins que le bloc caché. Au pire, un menteur retarde la protection d'un nœud neuf, averti.
    fn look_for_rival(&mut self, tree: &HeaderTree, now: Instant) {
        if tree.final_block().is_some() {
            self.doubt = false;
            return;
        }
        let recent =
            |t: Option<Instant>, d| t.is_some_and(|t| now.saturating_duration_since(t) < d);
        if recent(self.last_doubt, RIVAL_EVERY) {
            return;
        }
        self.last_doubt = Some(now);
        let rival = tree.rival(RIVAL_BLOCKS);
        self.doubt = rival.is_some();
        if let Some(r) = rival.filter(|_| !recent(self.last_reminder, REMIND_EVERY)) {
            self.last_reminder = Some(now);
            eprintln!(
                "ATTENTION : deux chaînes se contredisent depuis le bloc {}, et ce nœud est trop neuf \
                 pour savoir laquelle est la bonne. Ne pas miner ni accepter de paiement avant \
                 d'avoir comparé `monnaie chain list` avec un nœud de confiance, puis lancé \
                 `monnaie chain choose` avec la bonne chaîne",
                r.fork_height
            );
        }
    }

    /// Bloc donné par l'utilisateur (`--trusted-block`) : la chaîne devra le contenir, comme s'il
    /// était déjà définitif. Tant qu'il manque, le nœud ne mine pas.
    pub fn trust(
        &mut self,
        tree: &mut HeaderTree,
        height: u32,
        hash: Hash256,
    ) -> Result<(), String> {
        match tree.active_hash_at(height) {
            Some(h) if h == hash => tree.raise_final(&hash),
            Some(_) => {
                return Err(format!(
                    "ce nœud suit une chaîne qui ne contient pas le bloc de confiance {height} : \
                     vérifier son empreinte, puis `monnaie chain choose`, ou repartir d'un dossier \
                     neuf (garder wallet.json)"
                ))
            }
            // Jamais à la place d'un bloc définitif : rien ne dit que celui-ci en descend.
            None if tree.final_block().is_some_and(|f| f != hash) => {
                return Err(format!(
                "ce nœud a déjà des blocs définitifs, et pas encore le bloc {height} : relancer \
                     sans --trusted-block, qui sert au premier démarrage"
            ))
            }
            None => {
                let chosen = tree.chosen();
                tree.restore_final(Some((hash, height)), chosen);
            }
        }
        self.save(tree)
            .map_err(|e| format!("{} : {e}", self.file.display()))
    }

    /// Signale que le bloc définitif manque (données plus anciennes que `final`, changement de
    /// chaîne interrompu), et comment en sortir s'il ne revient pas.
    fn remind(&mut self, tree: &HeaderTree, now: Instant) {
        let Some(last) = tree.final_block().filter(|h| !tree.is_active(h)) else {
            if !self.doubt {
                self.last_reminder = None;
            }
            return;
        };
        let recent = |t: Instant| now.saturating_duration_since(t) < REMIND_EVERY;
        if !self.last_reminder.is_some_and(recent) {
            self.last_reminder = Some(now);
            eprintln!(
                "ATTENTION : pas de minage avant d'avoir retrouvé le bloc définitif {} (hauteur \
                 {}). S'il ne revient pas : `monnaie chain list`, puis `monnaie chain choose` avec \
                 la chaîne à garder",
                internal_to_hex(&last),
                tree.final_height()
            );
        }
    }

    /// Écrit l'état sur le disque, fichier entier ou rien.
    pub fn save(&mut self, tree: &HeaderTree) -> std::io::Result<()> {
        let state = (tree.final_block(), tree.chosen());
        let mut text = String::new();
        if let Some(h) = state.0 {
            text += &format!("final {} {}\n", internal_to_hex(&h), tree.final_height());
        }
        if let Some(h) = state.1 {
            text += &format!("chosen {}\n", internal_to_hex(&h));
        }
        text += &format!("clock {}\n", self.clock.as_secs());
        for (h, at) in &self.seen {
            text += &format!("seen {} {}\n", internal_to_hex(h), at.as_secs());
        }
        text += "end\n";
        self.write_failed = true;
        let tmp = self.file.with_extension("tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &self.file)?;
        #[cfg(unix)] // Windows ne sait pas ouvrir un dossier.
        if let Some(dir) = self.file.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        self.write_failed = false;
        self.saved = state;
        Ok(())
    }
}

/// Hash affiché (64 chiffres hexadécimaux) vers l'ordre interne.
pub fn parse_hash(s: &str) -> Option<Hash256> {
    let mut h: Hash256 = crate::mining::from_hex(s)?.try_into().ok()?;
    h.reverse();
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::chainstate::testutil::{block_on, g, grow, temp_dir};
    use crate::chainstate::{add_block, retry, BlockOutcome, BlockReject};
    use crate::mining::{dispatch_rpc, LocalNode, LocalTemplateSource, TemplateSource};
    use crate::node::open_node;
    use crate::params;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// `minutes` passages d'une minute.
    fn wait(n: &mut LocalNode, t: &mut Instant, minutes: u32, connected: bool) {
        for _ in 0..minutes {
            *t += Duration::from_secs(60);
            n.finality.tick(&mut n.tree, *t, connected);
        }
    }

    /// Branche concurrente de `count` blocs au-dessus de `from`, donnée bloc par bloc.
    fn rival(n: &mut LocalNode, from: Hash256, count: usize) -> Hash256 {
        let mut tip = from;
        for _ in 0..count {
            let b = block_on(n, &tip, vec![], 9);
            tip = b.header.hash();
            add_block(n, b).unwrap();
        }
        tip
    }

    #[test]
    fn late_heavier_branch_is_refused_after_two_hours() {
        for (minutes, connected, refused) in
            [(119, true, false), (123, true, true), (600, false, false)]
        {
            let dir = temp_dir(&format!("final-{minutes}"));
            let mut n = open_node(&dir).unwrap();
            let mut t = Instant::now();
            let ours = *grow(&mut n, g(), 5, 1).last().unwrap();
            wait(&mut n, &mut t, 1, connected);
            wait(&mut n, &mut t, minutes, connected);
            let theirs = rival(&mut n, g(), 8);
            let want = if refused { ours } else { theirs };
            assert_eq!(
                n.tree.active_tip(),
                want,
                "{minutes} min, pair : {connected}"
            );
            assert_eq!(n.tree.best_tip(), want);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn slow_pace_never_freezes_the_last_blocks() {
        use crate::chainstate::{add_block, testutil::block_after};
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(3)));
        params::TEST_SLOW_HEIGHT.with(|c| c.set(Some(5)));
        let dir = temp_dir("slow-final");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        let mine = |n: &mut LocalNode, from: Hash256, count: usize, tag: u8| {
            (0..count).fold(from, |tip, _| {
                let b = block_after(n, &tip, vec![], tag, 600);
                let hash = b.header.hash();
                add_block(n, b).unwrap();
                hash
            })
        };
        let start = n.tree.active_tip();
        let fork = mine(&mut n, start, 10, 1);
        wait(&mut n, &mut t, 1, true);
        // Des heures sans bloc : seul ce qui est 6 blocs plus bas est figé.
        mine(&mut n, fork, 1, 1);
        wait(&mut n, &mut t, 300, true);
        assert_eq!(n.tree.active_final_height(), Some(5));
        // L'autre dernier bloc, suivi d'un deuxième, passe donc encore.
        let other = mine(&mut n, fork, 2, 2);
        assert_eq!(n.tree.active_tip(), other);
        // 6 blocs de plus d'un coup, pas encore 2 h : rien de neuf n'est figé au-dessus du 10.
        mine(&mut n, other, 6, 2);
        wait(&mut n, &mut t, 60, true);
        assert_eq!(n.tree.active_final_height(), Some(10));
        wait(&mut n, &mut t, 120, true);
        assert_eq!(n.tree.active_final_height(), Some(12));
        drop(n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_node_facing_two_long_chains_waits_for_its_user() {
        let dir = temp_dir("final-doubt");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        // Chaîne pas encore téléchargée, puis petit orphelin : rien d'anormal.
        heads(&mut n, g(), 15, 4);
        wait(&mut n, &mut t, 1, true);
        assert!(!n.finality.in_doubt(&n.tree));
        let heavy = rival(&mut n, g(), 20);
        let short = heads(&mut n, g(), 9, 5);
        n.tree.mark_invalid(&n.tree.rival(10).unwrap().hash.clone());
        wait(&mut n, &mut t, 1, true);
        assert!(!n.finality.in_doubt(&n.tree));
        // Un bloc de plus : la contradiction est là, plus rien ne se fige.
        heads(&mut n, short[8].header.hash(), 1, 5);
        wait(&mut n, &mut t, 600, true);
        assert!(n.finality.in_doubt(&n.tree));
        assert_eq!(n.tree.final_block(), None);
        // L'utilisateur tranche, ici pour la chaîne déjà suivie.
        assert!(n.tree.choose(&heavy));
        assert_eq!(n.tree.final_block(), Some(heavy));
        wait(&mut n, &mut t, 1, true);
        assert!(!n.finality.in_doubt(&n.tree));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trusted_block_decides_between_two_chains() {
        let dir = temp_dir("final-trust");
        let mut n = open_node(&dir).unwrap();
        let good = heads(&mut n, g(), 5, 1);
        let last = good[4].header.hash();
        n.finality.trust(&mut n.tree, 5, last).unwrap();
        // La chaîne plus lourde arrive entière la première : elle est refusée.
        for b in heads(&mut n, g(), 8, 9) {
            let _ = add_block(&mut n, b);
        }
        assert!(n.tree.height_of(&n.tree.active_tip()) < Some(5));
        for b in good {
            add_block(&mut n, b).unwrap();
        }
        assert_eq!(n.tree.active_tip(), last);
        drop(n);
        // Même commande au démarrage suivant ; un autre bloc est refusé sans rien changer.
        let mut n = open_node(&dir).unwrap();
        n.finality.trust(&mut n.tree, 5, last).unwrap();
        let err = n.finality.trust(&mut n.tree, 5, [7; 32]).unwrap_err();
        assert!(err.contains("bloc de confiance 5"), "{err}");
        // Plus haut que la chaîne : le bloc définitif reste en place.
        let err = n.finality.trust(&mut n.tree, 50, [7; 32]).unwrap_err();
        assert!(err.contains("déjà des blocs définitifs"), "{err}");
        assert_eq!(
            (n.tree.final_block(), n.tree.final_height()),
            (Some(last), 5)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_reorganisation_still_works_above_the_final_block() {
        let dir = temp_dir("final-recent");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        let old = grow(&mut n, g(), 5, 1);
        wait(&mut n, &mut t, 123, true);
        assert_eq!(n.tree.final_block(), Some(old[4]));
        grow(&mut n, old[4], 3, 1);
        wait(&mut n, &mut t, 5, true);
        let theirs = rival(&mut n, old[4], 4);
        assert_eq!(n.tree.active_tip(), theirs);
        // Les blocs de la nouvelle chaîne attendent à leur tour deux heures.
        wait(&mut n, &mut t, 117, true);
        assert_eq!(n.tree.final_block(), Some(old[4]));
        wait(&mut n, &mut t, 6, true);
        assert_eq!(n.tree.final_block(), Some(theirs));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn final_block_survives_a_restart() {
        let dir = temp_dir("final-restart");
        let mut t = Instant::now();
        let ours = {
            let mut n = open_node(&dir).unwrap();
            let ours = grow(&mut n, g(), 5, 1);
            wait(&mut n, &mut t, 123, true);
            ours[4]
        };
        let mut n = open_node(&dir).unwrap();
        assert_eq!(n.tree.final_block(), Some(ours));
        rival(&mut n, g(), 8);
        assert_eq!(n.tree.active_tip(), ours);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// En-têtes de `count` blocs au-dessus de `from`, sans leurs blocs (rendus).
    fn heads(n: &mut LocalNode, from: Hash256, count: usize, tag: u8) -> Vec<Block> {
        let mut tip = from;
        (0..count)
            .map(|_| {
                let b = block_on(n, &tip, vec![], tag);
                tip = b.header.hash();
                let now = crate::consensus::now();
                n.tree.accept_header(b.header, now).unwrap();
                b
            })
            .collect()
    }

    fn corrupt(mut b: Block) -> Block {
        b.txs[0].outputs[0].value += 1;
        b.header.merkle_root = b.compute_merkle_root().0;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        b
    }

    /// Nœud neuf avec 5 blocs définitifs ; rend sa pointe.
    fn settled(dir: &Path, t: &mut Instant) -> (LocalNode, Hash256) {
        let _ = std::fs::remove_dir_all(dir);
        let mut n = open_node(dir).unwrap();
        let ours = *grow(&mut n, g(), 5, 1).last().unwrap();
        wait(&mut n, t, 123, true);
        assert_eq!(n.tree.final_block(), Some(ours));
        (n, ours)
    }

    fn rpc_choose(node: &Arc<Mutex<LocalNode>>, h: &Hash256) -> serde_json::Value {
        dispatch_rpc("choosechain", &json!([internal_to_hex(h)]), node).unwrap()
    }

    #[test]
    fn operator_can_choose_a_chain_even_with_less_work() {
        let dir = temp_dir("final-choose");
        let (mut n, ours) = settled(&dir, &mut Instant::now());
        let theirs = rival(&mut n, g(), 8);
        assert_eq!(n.tree.active_tip(), ours);
        assert!(n.tree.choose(&theirs));
        assert!(retry(&mut n).is_some());
        assert_eq!(n.tree.active_tip(), theirs);
        // Retour : la chaîne de 5 blocs a moins de travail que celle de 8.
        assert!(n.tree.choose(&ours));
        assert!(retry(&mut n).is_some());
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (ours, ours));
        assert_eq!(n.tree.best_tip(), ours);
        let b = block_on(&n, &ours, vec![], 1);
        assert!(matches!(
            add_block(&mut n, b),
            Ok(BlockOutcome::Connected(_))
        ));
        assert!(!n.tree.choose(&[7; 32]), "bloc inconnu");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_chosen_chain_changes_nothing() {
        let dir = temp_dir("final-invalid");
        let mut t = Instant::now();
        let (mut n, ours) = settled(&dir, &mut t);
        rival(&mut n, g(), 8); // refusée, et doit le rester
        let good = block_on(&n, &g(), vec![], 7);
        let tip = good.header.hash();
        add_block(&mut n, good).unwrap();
        let bad = corrupt(block_on(&n, &tip, vec![], 7));
        let bad_hash = bad.header.hash();
        add_block(&mut n, bad).unwrap();
        assert!(n.tree.choose(&bad_hash));
        assert!(retry(&mut n).is_none());
        assert_eq!((n.tree.chosen(), n.tree.final_block()), (None, Some(ours)));
        assert!(retry(&mut n).is_none());
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (ours, ours));
        assert_eq!(n.tree.best_tip(), ours);
        wait(&mut n, &mut t, 2, true);
        drop(n);
        let n = open_node(&dir).unwrap();
        assert_eq!((n.tree.chosen(), n.tree.final_block()), (None, Some(ours)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_choice_survives_a_restart_and_the_old_chain_keeps_mining() {
        let dir = temp_dir("final-pending");
        let (mut n, ours) = settled(&dir, &mut Instant::now());
        let light = heads(&mut n, g(), 3, 9);
        let heavy = heads(&mut n, g(), 8, 7);
        let last = light[2].header.hash();
        let node = Arc::new(Mutex::new(n));
        assert_eq!(rpc_choose(&node, &last)["done"], false);
        let mut src = LocalTemplateSource::new(Arc::clone(&node));
        let tpl = src.get_block_template().unwrap();
        assert_eq!(tpl.previousblockhash, ours);
        let b = block_on(&node.lock().unwrap(), &ours, vec![], 1);
        src.submit_block(&b).unwrap();
        let ours = b.header.hash();
        drop((src, node));

        let mut n = open_node(&dir).unwrap();
        assert_eq!(n.tree.chosen(), Some(last));
        for b in heavy {
            add_block(&mut n, b).unwrap();
        }
        assert_eq!(n.tree.active_tip(), ours, "ancienne protection gardée");
        for b in light {
            add_block(&mut n, b).unwrap();
        }
        assert_eq!((n.tree.active_tip(), n.tree.best_tip()), (last, last));
        assert_eq!((n.tree.chosen(), n.tree.final_block()), (None, Some(last)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chosen_block_is_enough_even_if_a_later_one_is_withheld() {
        let dir = temp_dir("final-withheld");
        let (mut n, _) = settled(&dir, &mut Instant::now());
        let theirs = heads(&mut n, g(), 8, 9);
        for b in &theirs[..7] {
            let _ = add_block(&mut n, b.clone());
        }
        let x = theirs[6].header.hash();
        let node = Arc::new(Mutex::new(n));
        assert_eq!(rpc_choose(&node, &x)["done"], true);
        assert_eq!(node.lock().unwrap().tree.active_tip(), x);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn choosing_a_block_of_our_own_chain_only_cancels_a_pending_choice() {
        let dir = temp_dir("final-own");
        let (mut n, ours) = settled(&dir, &mut Instant::now());
        let first = n.tree.active_hash_at(1).unwrap();
        let fork = n.tree.active_hash_at(2).unwrap();
        rival(&mut n, fork, 8);
        let waiting = heads(&mut n, g(), 2, 7)[1].header.hash();
        assert!(n.tree.choose(&waiting));
        assert!(n.tree.choose(&first));
        assert!(retry(&mut n).is_none());
        assert_eq!((n.tree.chosen(), n.tree.final_block()), (None, Some(ours)));
        assert_eq!((n.tree.active_tip(), n.tree.best_tip()), (ours, ours));
        let new = grow(&mut n, ours, 1, 1)[0];
        assert!(n.tree.choose(&new));
        assert!(retry(&mut n).is_none());
        assert_eq!(n.tree.final_block(), Some(ours), "pas définitif plus tôt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_chosen_chain_and_the_way_back() {
        let dir = temp_dir("final-long");
        let _ = std::fs::remove_dir_all(&dir);
        let mut n = open_node(&dir).unwrap();
        let ours = *grow(&mut n, g(), 200, 1).last().unwrap();
        wait(&mut n, &mut Instant::now(), 123, true);
        let theirs = heads(&mut n, g(), 150, 9);
        let tip = theirs[149].header.hash();
        assert!(n.tree.choose(&tip));
        for b in theirs {
            let _ = add_block(&mut n, b);
        }
        assert_eq!(n.tree.active_tip(), tip);
        assert!(n.tree.choose(&ours));
        assert!(retry(&mut n).is_some());
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (ours, ours));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arrival_times_survive_a_restart_without_the_time_spent_off() {
        let dir = temp_dir("final-times");
        let mut t = Instant::now();
        let ours = {
            let mut n = open_node(&dir).unwrap();
            let ours = grow(&mut n, g(), 5, 1);
            wait(&mut n, &mut t, 100, true);
            ours[4]
        };
        t += Duration::from_secs(36_000); // éteint
        let mut n = open_node(&dir).unwrap();
        wait(&mut n, &mut t, 15, true);
        assert_eq!(n.tree.final_block(), None, "le temps éteint ne compte pas");
        wait(&mut n, &mut t, 10, true);
        assert_eq!(n.tree.final_block(), Some(ours));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_switch_waits_for_the_final_block() {
        let dir = temp_dir("final-cut");
        let mut t = Instant::now();
        let (n, ours) = settled(&dir, &mut t);
        drop(n);
        // Arrêt brutal pendant un changement de chaîne : le nœud n'est plus sur son bloc définitif.
        let blocks: Vec<Block> = {
            let mut n = open_node(&dir).unwrap();
            (1..=5)
                .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
                .collect()
        };
        let fresh = temp_dir("final-cut2");
        drop(open_node(&fresh).unwrap());
        std::fs::copy(dir.join("final"), fresh.join("final")).unwrap();
        let mut n = open_node(&fresh).unwrap();
        assert_eq!(n.tree.final_block(), Some(ours));
        rival(&mut n, g(), 8);
        wait(&mut n, &mut t, 300, true);
        assert_eq!(
            n.utxo.height(),
            4,
            "rien d'autre à la hauteur du bloc définitif"
        );
        assert_eq!(n.tree.final_block(), Some(ours));
        let node = Arc::new(Mutex::new(n));
        let mut src = LocalTemplateSource::new(Arc::clone(&node));
        assert!(src.get_block_template().is_err());
        for b in blocks {
            let _ = add_block(&mut node.lock().unwrap(), b);
        }
        assert_eq!(node.lock().unwrap().tree.active_tip(), ours);
        src.get_block_template().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh);
    }

    #[test]
    fn damaged_file_is_ignored_whole() {
        let dir = temp_dir("final-damaged");
        let (n, _) = settled(&dir, &mut Instant::now());
        drop(n);
        let text = std::fs::read_to_string(dir.join("final")).unwrap();
        for bad in [&text.as_bytes()[..text.len() - 4], &[0xff; 65][..], b""] {
            std::fs::write(dir.join("final"), bad).unwrap();
            assert_eq!(open_node(&dir).unwrap().tree.final_block(), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_is_reported_and_tried_again() {
        let dir = temp_dir("final-disk");
        let mut t = Instant::now();
        let (mut n, ours) = settled(&dir, &mut t);
        std::fs::create_dir(dir.join("final.tmp")).unwrap(); // l'écriture échoue
        let theirs = rival(&mut n, g(), 8);
        let node = Arc::new(Mutex::new(n));
        let arg = json!([internal_to_hex(&theirs)]);
        assert!(dispatch_rpc("choosechain", &arg, &node).is_err());
        let text = || std::fs::read_to_string(dir.join("final")).unwrap();
        {
            // Un choix qui serait perdu au redémarrage n'est pas appliqué.
            let mut n = node.lock().unwrap();
            assert_eq!((n.tree.chosen(), n.tree.final_block()), (None, Some(ours)));
            assert!(retry(&mut n).is_none());
            assert_eq!((n.tree.active_tip(), n.tree.best_tip()), (ours, ours));
            assert!(text().contains(&internal_to_hex(&ours)));
        }
        std::fs::remove_dir(dir.join("final.tmp")).unwrap();
        assert_eq!(rpc_choose(&node, &theirs)["done"], true);
        let mut n = node.lock().unwrap();
        // Échec après le changement : écrit au passage suivant.
        std::fs::create_dir(dir.join("final.tmp")).unwrap();
        let theirs = grow(&mut n, theirs, 1, 9)[0];
        wait(&mut n, &mut t, 123, true);
        assert!(!text().contains(&format!("final {}", internal_to_hex(&theirs))));
        std::fs::remove_dir(dir.join("final.tmp")).unwrap();
        wait(&mut n, &mut t, 2, true);
        assert!(text().contains(&format!("final {}", internal_to_hex(&theirs))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refused_headers_leave_room_for_honest_ones() {
        let dir = temp_dir("final-room");
        let (mut n, ours) = settled(&dir, &mut Instant::now());
        n.tree.set_max_side(20);
        let mut h = *n.tree.get(&g()).unwrap();
        let mut prev = g();
        for i in 0..30 {
            (h.prev_block, h.nonce) = (prev, i);
            let heavy = crate::pow::U256([1 << 40, 0, 0, 0]);
            prev = n.tree.insert_unchecked(h, heavy);
        }
        grow(&mut n, ours, 1, 1);
        let rival = block_on(&n, &ours, vec![], 4).header;
        let now = crate::consensus::now();
        for _ in 0..15 {
            let _ = n.tree.accept_header_from(5, rival, now);
        }
        assert!(n.tree.get(&rival.hash()).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refused_branch_is_not_a_fallback_while_blocks_are_missing() {
        let dir = temp_dir("final-fallback");
        let (mut n, ours) = settled(&dir, &mut Instant::now());
        // La meilleure chaîne attend un bloc ; la branche refusée est entière et plus lourde.
        let next = heads(&mut n, ours, 1, 3);
        let mut theirs = g();
        for _ in 0..8 {
            let b = block_on(&n, &theirs, vec![], 9);
            theirs = b.header.hash();
            assert!(matches!(add_block(&mut n, b), Err(BlockReject::Missing(_))));
        }
        assert_eq!(n.tree.best_tip(), next[0].header.hash());
        assert_eq!(n.tree.active_tip(), ours);
        assert!(crate::chainstate::missing_on_branch(&n, &theirs, 9).is_empty());
        let more = heads(&mut n, theirs, 2, 9)[1].header.hash();
        assert!(crate::chainstate::missing_on_branch(&n, &more, 9).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Arrêt brutal juste après un changement choisi à la main : `final` tel qu'il était pendant.
    #[test]
    fn choice_is_on_disk_before_the_switch() {
        let dir = temp_dir("final-order");
        let (mut n, _) = settled(&dir, &mut Instant::now());
        let old: Vec<Block> = (1..=5)
            .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
            .collect();
        let theirs = rival(&mut n, g(), 3); // plus légère
        let during = Arc::new(Mutex::new(String::new()));
        let (file, copy) = (dir.join("final"), Arc::clone(&during));
        n.finality.before_switch = Some(Box::new(move || {
            *copy.lock().unwrap() = std::fs::read_to_string(&file).unwrap();
        }));
        let node = Arc::new(Mutex::new(n));
        assert_eq!(rpc_choose(&node, &theirs)["done"], true);
        drop(node);
        let during = during.lock().unwrap().clone();
        assert!(during.contains(&format!("chosen {}", internal_to_hex(&theirs))));
        std::fs::write(dir.join("final"), during).unwrap();

        let mut n = open_node(&dir).unwrap();
        assert_eq!(
            (n.tree.chosen(), n.tree.final_block()),
            (None, Some(theirs))
        );
        for b in old {
            let _ = add_block(&mut n, b); // un pair garde l'ancienne chaîne, plus lourde
        }
        assert_eq!(n.tree.active_tip(), theirs);
        let node = Arc::new(Mutex::new(n));
        LocalTemplateSource::new(node).get_block_template().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Données de chaîne effacées, `final` gardé : le nœud refait sa chaîne bloc par bloc, même
    /// quand le bloc définitif est plus loin que les en-têtes gardés hors chaîne.
    #[test]
    fn older_chain_data_catch_up_step_by_step() {
        let (dir, fresh) = (temp_dir("final-old"), temp_dir("final-old2"));
        let mut n = open_node(&dir).unwrap();
        let ours = *grow(&mut n, g(), 60, 1).last().unwrap();
        wait(&mut n, &mut Instant::now(), 123, true);
        let blocks: Vec<Block> = (1..=60)
            .map(|h| Block::parse(&n.blocks.get(h).unwrap().unwrap()).unwrap())
            .collect();
        drop(n);
        drop(open_node(&fresh).unwrap());
        std::fs::copy(dir.join("final"), fresh.join("final")).unwrap();
        for headers_first in [false, true] {
            let mut n = open_node(&fresh).unwrap();
            n.tree.set_max_side(20);
            let start = n.utxo.height() as usize;
            if headers_first {
                for b in &blocks[start..] {
                    n.tree
                        .accept_header(b.header, crate::consensus::now())
                        .unwrap();
                }
                assert_eq!(n.tree.best_tip(), ours);
            }
            let node = Arc::new(Mutex::new(n));
            let end = if headers_first { 60 } else { 30 };
            for (i, b) in blocks[start..end].iter().enumerate() {
                let mut src = LocalTemplateSource::new(Arc::clone(&node));
                assert!(src.get_block_template().is_err(), "pas de minage avant");
                let mut n = node.lock().unwrap();
                add_block(&mut n, b.clone()).unwrap();
                assert_eq!(n.utxo.height() as usize, start + i + 1);
            }
            let list = dispatch_rpc("getchains", &json!([]), &node).unwrap();
            assert_eq!(list["waiting_for_final"], end < 60);
            assert_eq!(list["final_height"], 60);
        }
        let node = Arc::new(Mutex::new(open_node(&fresh).unwrap()));
        assert_eq!(node.lock().unwrap().tree.active_tip(), ours);
        LocalTemplateSource::new(node).get_block_template().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh);
    }

    /// Le bloc définitif n'existe plus chez personne : l'opérateur garde la chaîne du nœud.
    #[test]
    fn way_out_when_the_final_block_is_lost() {
        let (dir, fresh) = (temp_dir("final-lost"), temp_dir("final-lost2"));
        drop(settled(&dir, &mut Instant::now()));
        drop(open_node(&fresh).unwrap());
        std::fs::copy(dir.join("final"), fresh.join("final")).unwrap();
        let mut n = open_node(&fresh).unwrap();
        let theirs = rival(&mut n, g(), 8);
        assert_eq!(n.utxo.height(), 4);
        let node = Arc::new(Mutex::new(n));
        rpc_choose(&node, &theirs);
        assert_eq!(node.lock().unwrap().tree.active_tip(), theirs);
        LocalTemplateSource::new(node).get_block_template().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh);
    }

    #[test]
    fn interrupted_switch_returns_to_a_lighter_final_block() {
        let dir = temp_dir("final-lighter");
        let mut n = open_node(&dir).unwrap();
        let theirs = rival(&mut n, g(), 8);
        let ours = heads(&mut n, g(), 5, 1);
        let last = ours[4].header.hash();
        n.tree.restore_final(Some((last, 5)), None);
        for b in ours {
            assert_eq!(n.tree.active_tip(), theirs);
            let _ = add_block(&mut n, b);
        }
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (last, last));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_pause_counts_for_one_minute() {
        let dir = temp_dir("final-pause");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        grow(&mut n, g(), 5, 1);
        wait(&mut n, &mut t, 2, true);
        t += Duration::from_secs(36_000); // machine en veille
        wait(&mut n, &mut t, 100, true);
        assert_eq!(n.tree.final_block(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absurd_times_do_not_stop_the_node() {
        let dir = temp_dir("final-absurd");
        let mut t = Instant::now();
        let mut n = open_node(&dir).unwrap();
        let ours = *grow(&mut n, g(), 5, 1).last().unwrap();
        wait(&mut n, &mut t, 1, true);
        drop(n);
        // Arrivée plus tard que l'horloge : ramenée à elle.
        let tip = internal_to_hex(&ours);
        std::fs::write(
            dir.join("final"),
            format!("clock 10\nseen {tip} 99999999\nend\n"),
        )
        .unwrap();
        let mut n = open_node(&dir).unwrap();
        wait(&mut n, &mut t, 123, true);
        assert_eq!(n.tree.final_block(), Some(ours));
        drop(n);
        std::fs::write(dir.join("final"), format!("clock {}\nend\n", u64::MAX)).unwrap();
        let mut n = open_node(&dir).unwrap();
        wait(&mut n, &mut t, 3, true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
