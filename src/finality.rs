//! Protection contre une chaîne publiée tard (à l'essai en regtest) : un bloc de la chaîne active
//! devient définitif quand ce nœud l'a depuis `params::max_split()` secondes. Une branche qui ne
//! le contient pas est alors refusée, quel que soit son travail. Ce n'est pas une règle de
//! validité : chaque nœud se fie à ce qu'il a vu, jamais aux dates des blocs.
//!
//! Seul compte le temps passé avec un pair connecté : un nœud isolé ne fige rien, et rejoint les
//! autres à son retour.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::header::{internal_to_hex, Hash256};
use crate::headertree::HeaderTree;

/// Temps compté au plus entre deux passages.
const MAX_STEP: Duration = Duration::from_secs(60);

pub struct Finality {
    file: PathBuf,
    /// Temps passé avec un pair connecté.
    clock: Duration,
    last: Option<Instant>,
    /// Pointes actives vues (hauteur, hash, `clock` à ce moment), de la plus ancienne à la plus
    /// récente.
    seen: VecDeque<(u32, Hash256, Duration)>,
}

impl Finality {
    /// Reprend le bloc définitif enregistré dans `dir`, s'il est encore sur la chaîne active.
    /// L'attente des blocs plus récents recommence à zéro.
    pub fn open(dir: &Path, tree: &mut HeaderTree) -> Finality {
        let file = dir.join("final");
        if crate::params::max_split().is_some() {
            if let Ok(text) = std::fs::read_to_string(&file) {
                match parse_hash(text.trim()) {
                    Some(h) if tree.is_active(&h) => {
                        tree.set_final(&h);
                    }
                    _ => eprintln!("{} : bloc définitif inconnu, ignoré", file.display()),
                }
            }
        }
        Finality {
            file,
            clock: Duration::ZERO,
            last: None,
            seen: VecDeque::new(),
        }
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
        if connected {
            self.clock += step.min(MAX_STEP);
        }
        while self.seen.back().is_some_and(|(_, h, _)| !tree.is_active(h)) {
            self.seen.pop_back();
        }
        let tip = tree.active_tip();
        if self.seen.back().is_none_or(|(_, h, _)| *h != tip) {
            let height = tree.height_of(&tip).unwrap_or(0);
            self.seen.push_back((height, tip, self.clock));
        }
        let mut old = None;
        while let Some((height, hash, at)) = self.seen.front().copied() {
            if self.clock - at <= Duration::from_secs(max as u64) {
                break;
            }
            old = Some((height, hash));
            if self.seen.len() == 1 {
                break; // la pointe reste connue
            }
            self.seen.pop_front();
        }
        let Some((height, hash)) = old else { return };
        // Un choix manuel pas encore appliqué (bloc hors de la chaîne active) reste en place.
        let newer = match tree.final_block() {
            Some(f) => tree.is_active(&f) && tree.height_of(&f).is_some_and(|h| h < height),
            None => height > 0,
        };
        if newer && tree.set_final(&hash) {
            self.save(&hash);
        }
    }

    /// Choix manuel : la chaîne devra contenir `hash`, même avec moins de travail.
    pub fn choose(&mut self, tree: &mut HeaderTree, hash: &Hash256) -> bool {
        let ok = tree.set_final(hash);
        if ok {
            self.save(hash);
        }
        ok
    }

    fn save(&self, hash: &Hash256) {
        let tmp = self.file.with_extension("tmp");
        let res = std::fs::write(&tmp, format!("{}\n", internal_to_hex(hash)))
            .and_then(|()| std::fs::rename(&tmp, &self.file));
        if let Err(e) = res {
            eprintln!("{} : {e}", self.file.display());
        }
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
    use crate::chainstate::testutil::{block_on, g, grow, temp_dir};
    use crate::chainstate::{add_block, retry, BlockOutcome};
    use crate::mining::LocalNode;
    use crate::node::open_node;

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

    #[test]
    fn operator_can_choose_a_chain_even_with_less_work() {
        let dir = temp_dir("final-choose");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        let ours = *grow(&mut n, g(), 5, 1).last().unwrap();
        wait(&mut n, &mut t, 123, true);
        let theirs = rival(&mut n, g(), 8);
        assert_eq!(n.tree.active_tip(), ours);
        assert!(n.finality.choose(&mut n.tree, &theirs));
        assert!(retry(&mut n).is_some());
        assert_eq!(n.tree.active_tip(), theirs);
        // Retour : la chaîne de 5 blocs a moins de travail que celle de 8.
        assert!(n.finality.choose(&mut n.tree, &ours));
        assert!(retry(&mut n).is_some());
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (ours, ours));
        assert_eq!(n.tree.best_tip(), ours);
        let b = block_on(&n, &ours, vec![], 1);
        assert!(matches!(
            add_block(&mut n, b),
            Ok(BlockOutcome::Connected(_))
        ));
        assert!(!n.finality.choose(&mut n.tree, &[7; 32]), "bloc inconnu");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_chosen_chain_gives_way_to_the_old_one() {
        let dir = temp_dir("final-invalid");
        let mut n = open_node(&dir).unwrap();
        let mut t = Instant::now();
        let ours = *grow(&mut n, g(), 5, 1).last().unwrap();
        wait(&mut n, &mut t, 123, true);
        let good = block_on(&n, &g(), vec![], 9);
        let tip = good.header.hash();
        add_block(&mut n, good).unwrap();
        let mut bad = block_on(&n, &tip, vec![], 9);
        bad.txs[0].outputs[0].value += 1;
        bad.header.merkle_root = bad.compute_merkle_root().0;
        while !bad.header.check_pow() {
            bad.header.nonce += 1;
        }
        let bad_hash = bad.header.hash();
        add_block(&mut n, bad).unwrap();
        assert!(n.finality.choose(&mut n.tree, &bad_hash));
        assert!(retry(&mut n).is_none());
        assert_eq!((n.tree.active_tip(), n.utxo.tip()), (ours, ours));
        assert_eq!(n.tree.best_tip(), ours);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
