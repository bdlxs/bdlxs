//! Preuve de travail RandomX (`rx/0` de Monero), pour les blocs minés par un processeur.
//!
//! Le calcul porte sur 76 octets rangés comme un bloc Monero, nonce à l'octet 39 : XMRig mine BXL
//! sans modification. L'identifiant du bloc reste le sha256d de l'en-tête.

use crate::header::{compact_to_target, sha256d, BlockHeader, Hash256};
use std::collections::HashSet;
use std::sync::Mutex;

/// Durée de vie d'une graine, en blocs.
pub const EPOCH: u32 = 2_048;
/// Une graine sert après autant de blocs : les mineurs ont le temps de la préparer.
const DELAY: u32 = 64;
/// Place du nonce dans `input`.
pub const NONCE_AT: usize = 39;
/// Pas assez de mémoire pour calculer : ce n'est pas une faute du bloc.
pub const UNAVAILABLE: &str = "randomx-unavailable";
const TAG: &[u8; 7] = b"BXLRX01";
/// Preuves justes retenues : un même bloc est vérifié à l'en-tête puis à la connexion.
const KEPT: usize = 8_192;

/// Hauteur du bloc dont le hash est la graine du bloc `height`.
pub fn seed_height(height: u32) -> u32 {
    height.saturating_sub(DELAY + 1) / EPOCH * EPOCH
}

/// Les octets calculés par le mineur.
pub fn input(h: &BlockHeader) -> [u8; 76] {
    let blank = BlockHeader { nonce: 0, ..*h };
    let mut out = [0; 76];
    out[..7].copy_from_slice(TAG);
    out[7..NONCE_AT].copy_from_slice(&sha256d(&blank.serialize()));
    out[NONCE_AT..NONCE_AT + 4].copy_from_slice(&h.nonce.to_le_bytes());
    out
}

/// Le résultat, lu en petit-boutiste, atteint-il cette cible (grand-boutiste) ?
pub fn meets(mut hash: Hash256, target: &[u8; 32]) -> bool {
    hash.reverse();
    hash <= *target
}

/// Vérifie la preuve de `h` avec la graine de sa branche. `Err` : calcul impossible sur cette
/// machine, ce n'est pas une faute du bloc.
pub fn check(h: &BlockHeader, seed: &Hash256) -> Result<bool, &'static str> {
    static GOOD: Mutex<Option<HashSet<(Hash256, Hash256)>>> = Mutex::new(None);
    let key = (h.hash(), *seed);
    if GOOD
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|g| g.contains(&key))
    {
        return Ok(true);
    }
    let Some(target) = compact_to_target(h.bits) else {
        return Ok(false);
    };
    if !meets(hash(seed, &input(h))?, &target) {
        return Ok(false);
    }
    let mut good = GOOD.lock().unwrap();
    let good = good.get_or_insert_with(HashSet::new);
    if good.len() >= KEPT {
        good.clear();
    }
    good.insert(key);
    Ok(true)
}

#[cfg(target_arch = "wasm32")]
pub fn hash(_seed: &Hash256, _input: &[u8]) -> Result<Hash256, &'static str> {
    Err(UNAVAILABLE)
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::hash;
#[cfg(test)]
pub use native::COUNT;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use randomx_rs::{RandomXCache, RandomXFlag, RandomXVM};

    struct Engine {
        seed: Hash256,
        vm: RandomXVM,
    }
    // SAFETY : la machine et son cache ne servent que derrière le verrou d'`ENGINE`, un fil à la
    // fois, et ne dépendent d'aucun état propre à un fil.
    unsafe impl Send for Engine {}

    static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

    pub(super) fn machine(flags: RandomXFlag, key: &[u8]) -> Option<RandomXVM> {
        let cache = RandomXCache::new(flags, key).ok()?;
        RandomXVM::new(flags, Some(cache), None).ok()
    }

    #[cfg(test)]
    thread_local! {
        /// Calculs faits par ce fil.
        pub static COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// RandomX de `input`. Une seule graine en mémoire (256 Mio) : en changer prend une seconde.
    pub fn hash(seed: &Hash256, input: &[u8]) -> Result<Hash256, &'static str> {
        #[cfg(test)]
        COUNT.with(|c| c.set(c.get() + 1));
        let mut engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        if engine.as_ref().is_none_or(|e| e.seed != *seed) {
            *engine = None; // rendre la mémoire avant d'en reprendre
                            // Le système peut interdire le JIT : sans lui, dix fois plus lent mais juste.
            let vm = machine(RandomXFlag::get_recommended_flags(), seed)
                .or_else(|| machine(RandomXFlag::FLAG_DEFAULT, seed))
                .ok_or(UNAVAILABLE)?;
            *engine = Some(Engine { seed: *seed, vm });
        }
        let out = engine.as_ref().unwrap().vm.calculate_hash(input);
        out.ok().and_then(|h| h.try_into().ok()).ok_or(UNAVAILABLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(nonce: u32) -> BlockHeader {
        BlockHeader {
            version: 0x2000_0200,
            prev_block: [1; 32],
            merkle_root: [2; 32],
            time: 3,
            bits: 0x207f_ffff,
            nonce,
        }
    }

    #[test]
    fn matches_the_reference() {
        use randomx_rs::RandomXFlag;
        let want = "639183aae1bf4c9a35884cb46b09cad9175f04efd7684e7262a0ac1c2f0b4e3f";
        for flags in [
            RandomXFlag::get_recommended_flags(),
            RandomXFlag::FLAG_DEFAULT,
        ] {
            let vm = native::machine(flags, b"test key 000").unwrap();
            let got = vm.calculate_hash(b"This is a test").unwrap();
            assert_eq!(crate::mining::to_hex(&got), want);
        }
    }

    #[test]
    fn input_has_the_monero_shape() {
        let (a, b) = (input(&header(0)), input(&header(0x0403_0201)));
        assert_eq!(&b[..7], b"BXLRX01");
        assert_eq!(b[39..43], [1, 2, 3, 4]);
        assert_eq!((&a[..39], &a[43..]), (&b[..39], &[0u8; 33][..]));
        let other = BlockHeader {
            time: 4,
            ..header(0)
        };
        assert_ne!(input(&other)[7..39], a[7..39]);
    }

    #[test]
    fn seeds_change_64_blocks_late() {
        assert_eq!(
            [0, 65, 2112, 2113, 4160, 4161].map(seed_height),
            [0, 0, 0, 2048, 2048, 4096]
        );
    }

    #[test]
    fn a_proof_is_kept_with_its_seed() {
        let (one, two) = ([1; 32], [2; 32]);
        // Un nonce juste avec la première graine et faux avec la seconde
        let h = (0..200)
            .map(header)
            .find(|h| {
                check(h, &one).unwrap()
                    && !meets(
                        hash(&two, &input(h)).unwrap(),
                        &compact_to_target(h.bits).unwrap(),
                    )
            })
            .unwrap();
        assert_eq!((check(&h, &two), check(&h, &one)), (Ok(false), Ok(true)));
    }
}
