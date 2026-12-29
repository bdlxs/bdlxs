//! Règles de consensus de la monnaie : version des blocs, difficulté LWMA-1 réajustée à
//! chaque bloc (ou ASERT + secours, à l'essai en regtest), horodatage, BIP34 et récompense.

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::params::{self, Pace, LWMA_WINDOW, MAX_FUTURE_BLOCK_TIME, TARGET_SPACING};
use crate::pow::{HeaderHistory, U256};
use crate::randomx;
use std::sync::Mutex;

/// Récompense maximale du bloc `height` : subvention + frais.
pub fn block_reward(height: u32, fees: i64) -> i64 {
    params::block_subsidy(height) + fees
}

/// Un en-tête déjà accepté n'a pas pu être relu : erreur de disque, pas une faute du bloc.
pub const UNREADABLE: &str = "header-unreadable";

/// Point de départ de l'horaire ASERT : le dernier bloc avant l'activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub height: u32,
    pub time: u32,
    /// Cible du premier bloc après l'ancre, avant hausse limitée et secours.
    pub bits: u32,
}

/// Ancre de la branche `history` pour une activation au bloc `activation`.
pub fn find_anchor<H: HeaderHistory>(history: &mut H, activation: u32) -> Option<Anchor> {
    // Le hash du bloc d'ancrage engage tout ce qui le précède : le calcul est refait seulement
    // quand on change de branche avant l'activation.
    static LAST: Mutex<Option<(Hash256, Anchor)>> = Mutex::new(None);
    let height = activation.checked_sub(1)?;
    let header = history.header_at(height)?;
    let hash = header.hash();
    if let Some((h, a)) = *LAST.lock().unwrap() {
        if h == hash {
            return Some(a);
        }
    }
    let anchor = Anchor {
        height,
        time: header.time,
        bits: lwma_bits(history, height)?, // rien n'est retenu après une lecture ratée
    };
    *LAST.lock().unwrap() = Some((hash, anchor));
    Some(anchor)
}

/// Ancre du rythme `SLOW` : le bloc avant `slow`, et la cible qu'ASERT donnait au suivant,
/// `SLOWDOWN` fois plus dure. L'horaire repart de là.
pub fn find_slow_anchor<H: HeaderHistory>(
    history: &mut H,
    activation: u32,
    slow: u32,
) -> Option<Anchor> {
    let height = slow.checked_sub(1)?;
    let old = history.asert_anchor(activation)?;
    let time = history.header_at(height)?.time;
    let limit = params::chain().pow_limit_bits;
    let bits = asert_bits(&old, &params::FAST, height, time, limit);
    Some(Anchor {
        height,
        time,
        bits: harder(bits, params::SLOWDOWN),
    })
}

/// Ancre avec une difficulté minimale : le grand-parent, et la cible du parent. L'horaire repart à
/// chaque bloc. Avec une ancre fixe, le retard pris au minimum s'ajouterait sans fin, et la
/// difficulté ne remonterait qu'une fois tout ce retard rattrapé.
fn parent_anchor<H: HeaderHistory>(history: &mut H, prev_height: u32) -> Option<Anchor> {
    let height = prev_height.checked_sub(1)?;
    Some(Anchor {
        height,
        time: history.header_at(height)?.time,
        bits: history.header_at(prev_height)?.bits,
    })
}

/// Cible `bits`, `times` fois plus dure.
fn harder(bits: u32, times: u32) -> u32 {
    let t = U256::from_compact(bits).div_u64(times as u64);
    t.max(U256([1, 0, 0, 0])).to_compact()
}

/// ASERT (aserti3-2d de Bitcoin Cash) : cible du bloc qui suit celui de
/// hauteur `prev_height`, daté `prev_time`, avant secours. Elle ne dépend que du retard ou de
/// l'avance de la chaîne sur son horaire depuis l'ancre.
pub fn asert_bits(
    anchor: &Anchor,
    pace: &Pace,
    prev_height: u32,
    prev_time: u32,
    limit_bits: u32,
) -> u32 {
    let count = (prev_height - anchor.height) as i64;
    let late = prev_time as i64 - anchor.time as i64 - pace.spacing as i64 * count;
    aserti3_2d(anchor.bits, late, pace.half_life, limit_bits)
}

/// Calcul d'aserti3-2d : `bits` × 2^(`late` / `half_life`), borné entre 1 et la limite.
fn aserti3_2d(bits: u32, late: i64, half_life: u32, limit_bits: u32) -> u32 {
    // Exposant en virgule fixe (16 bits après la virgule), arrondi vers zéro comme la référence.
    let exp = (late << 16) / half_life as i64;
    let (shifts, frac) = (exp >> 16, (exp & 0xffff) as u128);
    // 65536 × 2^frac, par le polynôme d'aserti3-2d.
    let factor = 65_536
        + ((195_766_423_245_049 * frac
            + 971_821_376 * frac * frac
            + 5_127 * frac * frac * frac
            + (1 << 47))
            >> 48);
    let limit = U256::from_compact(limit_bits);
    match U256::from_compact(bits).mul_shift(factor as u64, shifts - 16) {
        Some(t) if t <= limit => t.max(U256([1, 0, 0, 0])).to_compact(),
        _ => limit_bits,
    }
}

/// Hausse limitée : avant secours, la difficulté dépasse d'au plus 20 % celle du parent (secours
/// compris). Remplacer un bloc de secours isolé coûte alors plus cher que miner à sa suite, sauf
/// tout près de la difficulté minimale.
fn capped_bits(bits: u32, parent_bits: u32, limit_bits: u32) -> u32 {
    let floor = U256::from_compact(parent_bits).div_u64(6).mul_u64(5);
    let floor = floor.min(U256::from_compact(limit_bits));
    U256::from_compact(bits).max(floor).to_compact()
}

/// Nombre de doublements de la cible, `elapsed` secondes après le bloc précédent.
fn rescue_doublings(pace: &Pace, elapsed: u32) -> u32 {
    match elapsed.checked_sub(pace.rescue_start) {
        None | Some(0) => 0,
        Some(late) => 1 + late / pace.rescue_step,
    }
}

/// Secours : cible `bits` rendue plus facile quand aucun bloc ne vient.
pub fn rescue_bits(pace: &Pace, bits: u32, elapsed: u32, limit_bits: u32) -> u32 {
    let n = rescue_doublings(pace, elapsed);
    if n == 0 {
        return bits;
    }
    match U256::from_compact(bits).mul_shift(1, n as i64) {
        Some(t) if t <= U256::from_compact(limit_bits) => t.to_compact(),
        _ => limit_bits,
    }
}

/// Bits exigés du bloc qui suit `prev_height` s'il est daté de `time`.
pub fn required_bits<H: HeaderHistory>(history: &mut H, prev_height: u32, time: u32) -> u32 {
    required_bits_until(history, prev_height, time).0
}

/// Comme `required_bits`, avec les heures (comprises) entre lesquelles ces bits restent exigés.
pub fn required_bits_until<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    time: u32,
) -> (u32, u32, u32) {
    let height = prev_height + 1;
    let limit = params::sha_limit_bits(height);
    if params::cpu().is_some_and(|(h, _)| height >= h) {
        return sha_bits_until(history, prev_height, time, limit).unwrap_or((0, 0, u32::MAX));
    }
    let Some(activation) = params::asert_height().filter(|a| height >= *a) else {
        return (next_bits(history, prev_height), 0, u32::MAX);
    };
    let slow = params::slow_height().filter(|s| height >= *s);
    let pace = params::pace(height);
    let anchor = match (slow, params::hard()) {
        (Some(s), _) => history.slow_anchor(activation, s),
        (None, Some((h, _))) if height > h => parent_anchor(history, prev_height),
        _ => history.asert_anchor(activation),
    };
    let Some((anchor, prev)) = anchor.zip(history.header_at(prev_height)) else {
        // En-tête illisible : cible nulle, qu'aucun bloc n'atteint (voir `UNREADABLE`).
        return (0, 0, u32::MAX);
    };
    let base = asert_bits(&anchor, pace, prev_height, prev.time, limit);
    // Au changement de rythme, la hausse se compte depuis la cible du parent mise au nouveau rythme.
    let parent = match slow == Some(height) {
        true => harder(prev.bits, params::SLOWDOWN),
        false => prev.bits,
    };
    let base = capped_bits(base, parent, limit);
    rescue_window(pace, base, prev.time, time, limit)
}

/// Cible `base` après secours pour un bloc daté de `time` quand l'attente a commencé à `since`,
/// avec les heures (comprises) entre lesquelles elle reste la même.
fn rescue_window(pace: &Pace, base: u32, since: u32, time: u32, limit: u32) -> (u32, u32, u32) {
    let elapsed = time.saturating_sub(since);
    let bits = rescue_bits(pace, base, elapsed, limit);
    let at = |n: u32| {
        let after = pace
            .rescue_start
            .saturating_add(n.saturating_mul(pace.rescue_step));
        since.saturating_add(after)
    };
    match rescue_doublings(pace, elapsed) {
        0 => (bits, 0, at(0)),
        1 => (bits, at(0).saturating_add(1), at(1) - 1),
        n => (bits, at(n - 1), at(n) - 1),
    }
}

/// Algorithme d'un bloc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algo {
    Sha256d,
    RandomX,
}

/// Algorithme du bloc `height` d'après sa version ; `None` : inconnu.
pub fn algo(height: u32, version: i32) -> Option<Algo> {
    if params::cpu().is_none_or(|(h, _)| height < h) {
        return Some(Algo::Sha256d);
    }
    match version as u32 & params::VERSION_ALGO_MASK {
        0 => Some(Algo::Sha256d),
        params::VERSION_RANDOMX => Some(Algo::RandomX),
        _ => None,
    }
}

fn is_randomx(height: u32, h: &BlockHeader) -> bool {
    algo(height, h.version) == Some(Algo::RandomX)
}

/// Bits exigés du bloc de cet algorithme qui suit `prev_height`, et les heures entre lesquelles ils
/// le restent. `Err` : pas de bloc de cet algorithme ici.
pub fn required_bits_of<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    time: u32,
    algo: Algo,
) -> Result<(u32, u32, u32), &'static str> {
    match algo {
        Algo::Sha256d => Ok(required_bits_until(history, prev_height, time)),
        Algo::RandomX => randomx_bits_until(history, prev_height, time),
    }
}

/// SHA-256d à côté de RandomX : la règle de la difficulté minimale, sur les seuls blocs SHA-256d,
/// comme si les autres n'existaient pas. Jamais deux blocs RandomX de suite : les deux derniers
/// blocs SHA-256d sont à portée.
fn sha_bits_until<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    time: u32,
    limit: u32,
) -> Option<(u32, u32, u32)> {
    let mut last = |height: u32| -> Option<(u32, BlockHeader)> {
        let h = history.header_at(height)?;
        match is_randomx(height, &h) {
            true => Some((height - 1, history.header_at(height - 1)?)),
            false => Some((height, h)),
        }
    };
    let (height, parent) = last(prev_height)?;
    let (_, before) = last(height.checked_sub(1)?)?;
    let pace = params::pace(prev_height + 1);
    let late = parent.time as i64 - before.time as i64 - pace.spacing as i64;
    let base = aserti3_2d(parent.bits, late, pace.half_life, limit);
    let base = capped_bits(base, parent.bits, limit);
    Some(rescue_window(pace, base, parent.time, time, limit))
}

/// Difficulté RandomX : elle suit la durée du dernier tour des processeurs, qui commence au bloc
/// SHA-256d placé après leur bloc précédent.
fn randomx_bits_until<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    time: u32,
) -> Result<(u32, u32, u32), &'static str> {
    let (first, limit) = params::cpu()
        .filter(|(h, _)| prev_height + 1 >= *h)
        .ok_or("bad-algo")?;
    let floor = prev_height
        .saturating_sub(params::CPU_WINDOW)
        .max(first - 1);
    // Bloc RandomX le plus haut au-dessus de `floor`, jusqu'à `top` compris
    let mut find = |top: u32| -> Result<Option<(u32, BlockHeader)>, &'static str> {
        for height in (floor + 1..=top).rev() {
            let h = history.header_at(height).ok_or(UNREADABLE)?;
            if is_randomx(height, &h) {
                return Ok(Some((height, h)));
            }
        }
        Ok(None)
    };
    let Some((height, last)) = find(prev_height)? else {
        return Ok((limit, 0, u32::MAX));
    };
    if height == prev_height {
        return Err("randomx-twice");
    }
    let start = find(height - 1)?.map_or(floor, |(h, _)| h + 1);
    let start = history.header_at(start).ok_or(UNREADABLE)?.time;
    let turn = history.header_at(height + 1).ok_or(UNREADABLE)?.time;
    let pace = &params::CPU;
    let late = last.time as i64 - start as i64 - pace.spacing as i64;
    let base = aserti3_2d(last.bits, late, pace.half_life, limit);
    let base = capped_bits(base, last.bits, limit);
    Ok(rescue_window(pace, base, turn, time, limit))
}

/// Bits du bloc qui suit `prev_height` : LWMA-1 (zawy12) sur les `LWMA_WINDOW` derniers
/// intervalles, chacun plafonné à 6 × `TARGET_SPACING`. `start_bits` tant que la fenêtre
/// n'est pas remplie ; jamais plus facile que `pow_limit_bits`.
pub fn next_bits<H: HeaderHistory>(history: &mut H, prev_height: u32) -> u32 {
    lwma_bits(history, prev_height).unwrap_or(params::chain().start_bits)
}

/// `None` si un en-tête de la fenêtre est illisible.
fn lwma_bits<H: HeaderHistory>(history: &mut H, prev_height: u32) -> Option<u32> {
    let p = params::chain();
    let n = LWMA_WINDOW;
    if prev_height < n {
        return Some(p.start_bits);
    }
    let limit = U256::from_compact(p.pow_limit_bits);
    let t = TARGET_SPACING as i64;
    let k = (n as i64) * (n as i64 + 1) * t / 2;
    let first = prev_height - n;
    let start = history.header_at(first)?;
    let mut prev_time = start.time as i64;
    let mut weighted: i64 = 0;
    let mut avg_target = U256::ZERO;
    for (j, h) in (first + 1..=prev_height).enumerate() {
        let hdr = history.header_at(h)?;
        // Horodatages rendus croissants, pour qu'un bloc daté dans le passé ne compte pas
        // comme un intervalle négatif.
        let this_time = (hdr.time as i64).max(prev_time + 1);
        let solvetime = (this_time - prev_time).min(6 * t);
        prev_time = this_time;
        weighted += solvetime * (j as i64 + 1);
        avg_target = avg_target.add(U256::from_compact(hdr.bits).div_u64(n as u64));
    }
    let weighted = weighted.max(1) as u64;
    // next = avg × weighted / k, sans débordement : au-delà de la limite, on rend la limite.
    let scaled = avg_target.div_u64(k as u64);
    if scaled > limit.div_u64(weighted) {
        return Some(p.pow_limit_bits);
    }
    let next = scaled.mul_u64(weighted);
    Some(if next > limit {
        p.pow_limit_bits
    } else {
        next.to_compact()
    })
}

/// Avance permise à l'heure du bloc `height` sur l'horloge locale.
pub fn max_future(height: u32) -> u32 {
    match params::asert_height() {
        Some(a) if height >= a => params::ASERT_MAX_FUTURE,
        _ => MAX_FUTURE_BLOCK_TIME,
    }
}

/// Heure la plus ancienne permise au bloc qui suit `prev_height` : après la médiane des 11
/// derniers ; avec ASERT, après son parent aussi.
pub fn min_time<H: HeaderHistory>(history: &mut H, prev_height: u32) -> u32 {
    let mtp = history.median_time_past(prev_height);
    let parent = params::asert_height()
        .filter(|a| prev_height + 1 >= *a)
        .and_then(|_| history.header_at(prev_height))
        .map_or(0, |p| p.time);
    mtp.max(parent).saturating_add(1)
}

/// Contrôles de l'en-tête du bloc `height` dans son contexte (`now` = heure locale, Unix).
pub fn check_header_contextual<H: HeaderHistory>(
    header: &BlockHeader,
    height: u32,
    history: &mut H,
    now: u32,
) -> Result<(), &'static str> {
    if header.version as u32 & params::VERSION_TOP_MASK != params::VERSION_TOP_BITS {
        return Err("bad-version");
    }
    let prev = height.checked_sub(1).ok_or("bad-genesis")?;
    let algo = algo(height, header.version).ok_or("bad-algo")?;
    let bits = required_bits_of(history, prev, header.time, algo)?.0;
    if bits == 0 {
        return Err(UNREADABLE);
    }
    if header.bits != bits {
        return Err("bad-diffbits");
    }
    if algo == Algo::Sha256d && !header.check_pow() {
        return Err("high-hash");
    }
    if header.time < min_time(history, prev) {
        return Err("time-too-old");
    }
    if header.time > now.saturating_add(max_future(height)) {
        return Err("time-too-new");
    }
    // En dernier : ce calcul est lent, et un faux en-tête ne coûte rien à fabriquer.
    if algo == Algo::RandomX {
        let seed = history
            .seed(randomx::seed_height(height))
            .ok_or(UNREADABLE)?;
        if !randomx::check(header, &seed)? {
            return Err("high-hash");
        }
    }
    Ok(())
}

/// En-tête contextuel + BIP34. Les transactions sont vérifiées à la connexion (UTXO).
pub fn check_block_consensus<H: HeaderHistory>(
    block: &Block,
    height: u32,
    history: &mut H,
    now: u32,
) -> Result<(), &'static str> {
    check_header_contextual(&block.header, height, history, now)?;
    block.check_bip34(height)
}

/// Heure locale (Unix, secondes).
pub fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{encode_bip34_height, Block};
    use crate::header::BlockHeader;
    use crate::params::{self, TARGET_SPACING};
    use crate::pow::{HeaderHistory, U256};
    use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
    use crate::utxo::UtxoSet;

    struct VecHistory(Vec<BlockHeader>);
    impl HeaderHistory for VecHistory {
        fn height(&self) -> u32 {
            self.0.len() as u32 - 1
        }
        fn header_at(&mut self, h: u32) -> Option<BlockHeader> {
            self.0.get(h as usize).copied()
        }
    }

    const T0: u32 = 1_800_000_000;

    fn history(n: u32, spacing: u32, bits: u32) -> VecHistory {
        VecHistory(
            (0..=n)
                .map(|i| BlockHeader {
                    version: 0x2000_0000,
                    prev_block: [0; 32],
                    merkle_root: [0; 32],
                    time: T0 + i * spacing,
                    bits,
                    nonce: i,
                })
                .collect(),
        )
    }

    fn target(bits: u32) -> U256 {
        U256::from_compact(bits)
    }

    /// En-tête valide au-dessus de `hist` (bits attendus, PoW regtest trouvé).
    fn next_header(hist: &mut VecHistory, time: u32, version: i32) -> BlockHeader {
        let prev = hist.height();
        let mut h = BlockHeader {
            version,
            prev_block: hist.0[prev as usize].hash(),
            merkle_root: [7; 32],
            time,
            bits: required_bits(hist, prev, time),
            nonce: 0,
        };
        while !h.check_pow() {
            h.nonce += 1;
        }
        h
    }

    #[test]
    fn version_rule() {
        let mut hist = history(20, TARGET_SPACING, params::chain().start_bits);
        let t = T0 + 21 * TARGET_SPACING;
        for ok in [0x2000_0000u32, 0x3fff_e000] {
            let h = next_header(&mut hist, t, ok as i32);
            assert_eq!(
                check_header_contextual(&h, 21, &mut hist, t),
                Ok(()),
                "{ok:#x}"
            );
        }
        for bad in [0x0000_0000u32, 0x4000_0000, 0x6000_0000] {
            let h = next_header(&mut hist, t, bad as i32);
            assert_eq!(
                check_header_contextual(&h, 21, &mut hist, t),
                Err("bad-version"),
                "{bad:#x}"
            );
        }
    }

    #[test]
    fn start_bits_before_window() {
        let mut hist = history(10, TARGET_SPACING, 0x1f00_ffff);
        assert_eq!(next_bits(&mut hist, 10), params::chain().start_bits);
    }

    #[test]
    fn lwma_steady() {
        let bits = 0x1f00_ffff;
        let mut hist = history(200, TARGET_SPACING, bits);
        let next = target(next_bits(&mut hist, 200));
        let base = target(bits);
        assert!(next <= base.mul_u64(102).div_u64(100), "trop facile");
        assert!(next >= base.mul_u64(98).div_u64(100), "trop dur");
    }

    #[test]
    fn lwma_faster_blocks_raise_difficulty() {
        let bits = 0x1f00_ffff;
        let mut fast = history(200, TARGET_SPACING / 2, bits);
        let mut steady = history(200, TARGET_SPACING, bits);
        assert!(target(next_bits(&mut fast, 200)) < target(next_bits(&mut steady, 200)));
    }

    #[test]
    fn lwma_recovers_after_long_gap() {
        let bits = 0x1f00_ffff;
        let mut hist = history(200, TARGET_SPACING, bits);
        let before = target(next_bits(&mut hist, 200));
        let late = T0 + 200 * TARGET_SPACING + 6 * 3600;
        let h = next_header(&mut hist, late, 0x2000_0000);
        assert_eq!(check_header_contextual(&h, 201, &mut hist, late), Ok(()));
        hist.0.push(h);
        let after = target(next_bits(&mut hist, 201));
        assert!(
            after > before,
            "la difficulté doit baisser après une longue pause"
        );
    }

    #[test]
    fn difficulty_never_easier_than_limit() {
        let limit = params::chain().pow_limit_bits;
        let mut hist = history(200, 6 * 3600, limit);
        assert_eq!(next_bits(&mut hist, 200), limit);
    }

    #[test]
    fn timestamp_rules() {
        let mut hist = history(20, TARGET_SPACING, params::chain().start_bits);
        let mtp = hist.median_time_past(20);
        let now = T0 + 21 * TARGET_SPACING;
        let at_mtp = next_header(&mut hist, mtp, 0x2000_0000);
        assert_eq!(
            check_header_contextual(&at_mtp, 21, &mut hist, now),
            Err("time-too-old")
        );
        let too_new = next_header(&mut hist, now + 601, 0x2000_0000);
        assert_eq!(
            check_header_contextual(&too_new, 21, &mut hist, now),
            Err("time-too-new")
        );
        let edge = next_header(&mut hist, now + 600, 0x2000_0000);
        assert_eq!(check_header_contextual(&edge, 21, &mut hist, now), Ok(()));
    }

    #[test]
    fn wrong_bits_and_bad_pow_rejected() {
        let mut hist = history(20, TARGET_SPACING, params::chain().start_bits);
        let now = T0 + 21 * TARGET_SPACING;
        let mut h = next_header(&mut hist, now, 0x2000_0000);
        h.bits = 0x1f00_ffff;
        assert_eq!(
            check_header_contextual(&h, 21, &mut hist, now),
            Err("bad-diffbits")
        );
        let mut h = next_header(&mut hist, now, 0x2000_0000);
        while h.check_pow() {
            h.nonce += 1;
        }
        assert_eq!(
            check_header_contextual(&h, 21, &mut hist, now),
            Err("high-hash")
        );
    }

    fn coinbase(height: u32, value: i64) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: [encode_bip34_height(height), vec![0]].concat(),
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

    fn block(set: &UtxoSet, txs: Vec<Transaction>) -> Block {
        let mut b = Block {
            header: BlockHeader {
                version: 0x2000_0000,
                prev_block: set.tip(),
                merkle_root: [0; 32],
                time: T0,
                bits: 0,
                nonce: set.height(),
            },
            txs,
        };
        b.header.merkle_root = b.compute_merkle_root().0;
        b
    }

    #[test]
    fn coinbase_cannot_exceed_reward() {
        assert_eq!(block_reward(1, 0), 50 * params::COIN);
        assert_eq!(block_reward(1, 123), 50 * params::COIN + 123);
        let mut set = UtxoSet::new();
        let over = block(&set, vec![coinbase(1, block_reward(1, 0) + 1)]);
        assert_eq!(
            set.connect_block(&over, 1).unwrap_err().reason,
            "bad-cb-amount"
        );
        let exact = block(&set, vec![coinbase(1, block_reward(1, 0))]);
        assert!(set.connect_block(&exact, 1).is_ok());
    }

    #[test]
    fn block_needs_bip34_height() {
        let mut hist = history(20, TARGET_SPACING, params::chain().start_bits);
        let now = T0 + 21 * TARGET_SPACING;
        let header = next_header(&mut hist, now, 0x2000_0000);
        let mut cb = coinbase(21, 1);
        let good = Block {
            header,
            txs: vec![cb.clone()],
        };
        assert_eq!(check_block_consensus(&good, 21, &mut hist, now), Ok(()));
        cb.inputs[0].script_sig = [encode_bip34_height(22), vec![0]].concat();
        let bad = Block {
            header,
            txs: vec![cb],
        };
        assert_eq!(
            check_block_consensus(&bad, 21, &mut hist, now),
            Err("bad-cb-height")
        );
    }

    #[test]
    fn script_flags_active_from_genesis() {
        use crate::script::{CLTV, CONSENSUS_FLAGS, CSV, DERSIG, P2SH, WITNESS};
        for f in [P2SH, DERSIG, CLTV, CSV, WITNESS] {
            assert_ne!(CONSENSUS_FLAGS & f, 0);
        }
        // BIP66 : `<sig> <pubkey>` contre `OP_CHECKSIG OP_NOT`. Une signature vide est bien
        // encodée (CHECKSIG faux, NOT vrai : accepté) ; une signature non DER est refusée.
        let mut set = UtxoSet::new();
        let funding = Transaction {
            outputs: vec![TxOut {
                value: 1_000,
                script_pubkey: vec![0xac, 0x91],
            }],
            ..coinbase(1, 1_000)
        };
        let b1 = block(&set, vec![funding.clone()]);
        set.connect_block(&b1, 1).unwrap();
        for h in 2..=101 {
            let b = block(&set, vec![coinbase(h, 1)]);
            set.connect_block(&b, h).unwrap();
        }
        let spend = |sig: Vec<u8>| {
            let mut script_sig = vec![sig.len() as u8];
            script_sig.extend(&sig);
            script_sig.push(33);
            script_sig.extend([2u8; 33]);
            Transaction {
                version: 1,
                inputs: vec![TxIn {
                    prevout: OutPoint {
                        txid: funding.txid(),
                        vout: 0,
                    },
                    script_sig,
                    sequence: 0xffff_ffff,
                }],
                outputs: vec![TxOut {
                    value: 900,
                    script_pubkey: vec![0x51],
                }],
                witnesses: vec![],
                lock_time: 0,
            }
        };
        let bad = block(
            &set,
            vec![coinbase(102, 1), spend(vec![0x30, 0x01, 0x01, 0x01])],
        );
        assert_eq!(
            set.connect_block(&bad, 102).unwrap_err().reason,
            "mandatory-script-verify-flag-failed"
        );
        let good = block(&set, vec![coinbase(102, 1), spend(vec![])]);
        assert!(set.connect_block(&good, 102).is_ok());
    }

    #[test]
    fn asert_matches_the_simulator() {
        let raw = include_str!("../tests/data/asert_vectors.json");
        let rows: Vec<Vec<i64>> = serde_json::from_str::<serde_json::Value>(raw)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let r = r.as_array().unwrap();
                r.iter().map(|x| x.as_i64().unwrap()).collect()
            })
            .collect();
        assert!(rows.len() > 300);
        for r in rows {
            let anchor = Anchor {
                height: 500,
                time: 1_800_000_000,
                bits: r[1] as u32,
            };
            let time = (1_800_000_000 + 60 * r[2] + r[3]) as u32;
            let base = asert_bits(&anchor, &params::FAST, 500 + r[2] as u32, time, r[0] as u32);
            assert_eq!(base, r[4] as u32, "{r:?}");
            let base = capped_bits(base, r[5] as u32, r[0] as u32);
            assert_eq!(base, r[6] as u32, "{r:?}");
            let elapsed = r[7].max(0) as u32;
            assert_eq!(
                rescue_bits(&params::FAST, base, elapsed, r[0] as u32),
                r[8] as u32,
                "{r:?}"
            );
        }
    }

    #[test]
    fn asert_matches_the_official_bitcoin_cash_vectors() {
        let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
        let mut n = 0;
        for line in include_str!("../tests/data/bch_asert_vectors.txt").lines() {
            if line.starts_with('#') {
                continue;
            }
            let f: Vec<&str> = line.split(' ').collect();
            let int = |i: usize| f[i].parse::<i128>().unwrap();
            let late = int(4) - int(1) - 600 * (int(3) - int(0) + 1);
            let got = aserti3_2d(hex(f[2]), late as i64, 172_800, 0x1d00_ffff);
            assert_eq!(got, hex(f[5]), "{line}");
            n += 1;
        }
        assert!(n > 500, "{n}");
    }

    /// Historique dont la lecture de l'en-tête `.1` échoue une fois.
    struct Flaky(VecHistory, Option<u32>);
    impl HeaderHistory for Flaky {
        fn height(&self) -> u32 {
            self.0.height()
        }
        fn header_at(&mut self, h: u32) -> Option<BlockHeader> {
            if self.1 == Some(h) {
                self.1 = None;
                return None;
            }
            self.0.header_at(h)
        }
    }

    #[test]
    fn failed_read_gives_no_anchor_and_accuses_nobody() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(151)));
        let mut ok = history(200, 55, 0x1f00_ffff);
        let time = ok.0[150].time + 60;
        let want = next_bits(&mut ok, 150);
        let good = next_header(&mut VecHistory(ok.0[..=150].to_vec()), time, 0x2000_0000);
        // Dans la fenêtre de l'ancre, l'ancre elle-même.
        for bad in [120, 150] {
            let mut h = Flaky(VecHistory(ok.0[..=150].to_vec()), Some(bad));
            // Bits retenus pour l'échec : ceux d'une autre ancre, pas encore en mémoire.
            h.0 .0[150].nonce = 1_000 + bad;
            assert_eq!(
                check_header_contextual(&good, 151, &mut h, time),
                Err(UNREADABLE),
                "{bad}"
            );
            assert_eq!(required_bits(&mut h, 150, time), want, "{bad}");
        }
    }

    #[test]
    fn asert_starts_at_its_height_only() {
        let bits = 0x1e00_ffff;
        let mut hist = history(200, 55, bits); // un peu trop vite
        let lwma: Vec<u32> = (100..=200).map(|h| next_bits(&mut hist, h)).collect();
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(151)));
        let time = |h: u32| T0 + h * 55 + 60;
        for h in 100..150 {
            assert_eq!(required_bits(&mut hist, h, time(h)), lwma[h as usize - 100]);
        }
        // Premier bloc ASERT : même difficulté que LWMA, puis elle suit l'horaire.
        assert_eq!(required_bits(&mut hist, 150, time(150)), lwma[50]);
        let (a, b) = (lwma[50], required_bits(&mut hist, 200, time(200)));
        assert!(target(b) < target(a), "4 min d'avance : plus dur");
        assert!(target(b) > target(a).div_u64(2));
        // Hors du test, rien n'est actif.
        params::TEST_ASERT_HEIGHT.with(|c| c.set(None));
        assert_eq!(required_bits(&mut hist, 200, time(200)), lwma[100]);
    }

    #[test]
    fn difficulty_rises_at_most_a_fifth_above_the_parent() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        // 200 blocs en avance de plus de 3 h : ASERT seul demanderait 8 fois plus.
        let mut hist = history(300, 1, 0x1f00_ffff);
        let parent = target(hist.0[300].bits);
        let t = hist.0[300].time + 60;
        let got = target(required_bits(&mut hist, 300, t));
        assert_eq!(got, target(parent.div_u64(6).mul_u64(5).to_compact()));
        // Un parent trouvé par le secours laisse son successeur facile lui aussi.
        hist.0[300].bits = 0x2000_ffff;
        let eased = target(required_bits(&mut hist, 300, t));
        let want = target(0x2000_ffff).div_u64(6).mul_u64(5);
        assert_eq!(eased, target(want.to_compact()));
        // Un voisin du bloc de secours, daté d'un palier plus tôt, coûte plus que cette suite.
        assert!(target(0x2000_ffff).div_u64(2) < eased);
    }

    #[test]
    fn slow_pace_is_much_harder_from_its_height_only() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        let mut hist = history(150, TARGET_SPACING, 0x1e00_ffff);
        let t = hist.0[150].time;
        let before: Vec<u32> = (100..=150)
            .map(|h| required_bits(&mut hist, h, T0 + h * 60 + 60))
            .collect();
        params::TEST_SLOW_HEIGHT.with(|c| c.set(Some(151)));
        for h in 100..150 {
            let got = required_bits(&mut hist, h, T0 + h * 60 + 60);
            assert_eq!(got, before[h as usize - 100], "{h}");
        }
        // Le saut est immédiat, sans être freiné par la hausse limitée à 20 %.
        let first = required_bits(&mut hist, 150, t + 60);
        assert_eq!(first, harder(before[50], params::SLOWDOWN));
        // À l'heure du nouvel horaire : rien ne bouge. En avance : plus dur, d'un cinquième au plus.
        fn add(hist: &mut VecHistory, n: u32, dt: u32) -> u32 {
            for _ in 0..n {
                let p = *hist.0.last().unwrap();
                let time = p.time + dt;
                let bits = required_bits(hist, hist.height(), time);
                hist.0.push(BlockHeader { time, bits, ..p });
            }
            hist.0.last().unwrap().bits
        }
        let on_time = params::SLOW.spacing;
        assert_eq!(add(&mut hist, 30, on_time), first);
        let fast = add(&mut hist, 6, 60); // presque 42 h d'avance, pour une demi-vie de 48 h
        assert!(target(fast) < target(first).div_u64(10).mul_u64(7));
        assert!(target(fast) > target(first).div_u64(2));
        // Le secours attend 2 jours, puis un jour par palier.
        let base = add(&mut hist, 1, on_time);
        let h = hist.height();
        let t = hist.0[h as usize].time;
        let normal = required_bits(&mut hist, h, t + 172_800);
        assert!(target(normal) < target(base).mul_u64(2));
        for (after, times) in [(172_801, 2), (259_199, 2), (259_200, 4), (345_600, 8)] {
            let (bits, from, to) = required_bits_until(&mut hist, h, t + after);
            assert_eq!(bits, rescue_bits(&params::SLOW, normal, after, 0x207f_ffff));
            assert!(target(bits) > target(normal).mul_u64(times - 1), "{after}");
            assert!((from..=to).contains(&(t + after)));
            assert_ne!(required_bits(&mut hist, h, to + 1), bits);
            assert_ne!(required_bits(&mut hist, h, from - 1), bits);
        }
    }

    /// Ajoute `n` blocs, un toutes les `dt` secondes, avec les bits exigés ; rend les derniers.
    fn extend(hist: &mut VecHistory, n: u32, dt: u32) -> u32 {
        for _ in 0..n {
            let p = *hist.0.last().unwrap();
            let time = p.time + dt;
            let bits = required_bits(hist, hist.height(), time);
            hist.0.push(BlockHeader { time, bits, ..p });
        }
        hist.0.last().unwrap().bits
    }

    const MINIMUM: u32 = 0x1d00_ffff;

    #[test]
    fn minimum_difficulty_applies_from_its_height_even_in_a_rescue() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        params::TEST_HARD.with(|c| c.set(Some((151, MINIMUM))));
        let mut hist = history(149, TARGET_SPACING, 0x1e00_ffff);
        let before = extend(&mut hist, 1, 60);
        assert!(target(before) > target(MINIMUM).mul_u64(200), "bloc 150");
        // Le saut est immédiat, sans être freiné par la hausse limitée à 20 %.
        assert_eq!(extend(&mut hist, 1, 60), MINIMUM, "bloc 151");
        let t = hist.0.last().unwrap().time;
        for after in [1, 60, 1_300, 7_200, 1_000_000] {
            let h = hist.height();
            assert_eq!(required_bits(&mut hist, h, t + after), MINIMUM, "{after}");
        }
    }

    #[test]
    fn difficulty_rises_again_right_after_a_long_time_at_the_minimum() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        params::TEST_HARD.with(|c| c.set(Some((151, MINIMUM))));
        let mut hist = history(150, TARGET_SPACING, 0x1e00_ffff);
        // 200 blocs de 10 minutes : 30 h de retard sur un bloc par minute.
        assert_eq!(extend(&mut hist, 200, 600), MINIMUM);
        // 60 blocs instantanés valent une heure d'avance, donc une difficulté doublée.
        let up = target(extend(&mut hist, 60, 1));
        assert!(up < target(MINIMUM).mul_u64(100).div_u64(190), "monte");
        assert!(up > target(MINIMUM).mul_u64(100).div_u64(210), "sans excès");
        // À l'heure, elle tient (le premier bloc suit encore un bloc instantané) ; en retard, elle
        // redescend jusqu'au minimum.
        let up = target(extend(&mut hist, 1, 60));
        let held = target(extend(&mut hist, 60, 60));
        assert!(held <= up && held > up.mul_u64(99).div_u64(100));
        assert_eq!(extend(&mut hist, 20, 600), MINIMUM);
    }

    // ----- SHA-256d et RandomX -----

    const RX: i32 = 0x2000_0200;
    const RX_LIMIT: u32 = 0x1f08_0000;

    fn with_randomx(first: u32) {
        params::TEST_CPU.with(|c| c.set(Some((first, RX_LIMIT))));
    }

    /// Ajoute un bloc de cet algorithme, `dt` secondes après son parent.
    fn add(hist: &mut VecHistory, algo: Algo, dt: u32) -> BlockHeader {
        let p = *hist.0.last().unwrap();
        let time = p.time + dt;
        let bits = required_bits_of(hist, hist.height(), time, algo).unwrap().0;
        let version = if algo == Algo::RandomX {
            RX
        } else {
            0x2000_0000
        };
        hist.0.push(BlockHeader {
            version,
            time,
            bits,
            ..p
        });
        *hist.0.last().unwrap()
    }

    #[test]
    fn sha_rescue_eases_then_difficulty_rises_with_randomx_between() {
        let main = params::params_for(params::Network::Main);
        params::TEST_HARD.with(|c| c.set(main.hard));
        params::TEST_CPU.with(|c| c.set(main.cpu));
        params::TEST_EASED.with(|c| c.set(main.eased));
        let old_limit = main.hard.unwrap().1;
        let new_limit = main.eased.unwrap().1;
        let mut hist = history(10_297, 60, old_limit);
        add(&mut hist, Algo::RandomX, 60);
        assert_eq!(add(&mut hist, Algo::Sha256d, 7_140).bits, old_limit);

        let time = hist.0.last().unwrap().time;
        assert_eq!(required_bits(&mut hist, 10_299, time + 7_200), new_limit);
        assert_eq!(required_bits(&mut hist, 10_299, time + 86_400), new_limit);
        assert_eq!(add(&mut hist, Algo::Sha256d, 7_200).bits, new_limit);
        let mut previous = target(new_limit);
        for i in 0..120 {
            if i % 2 == 0 {
                add(&mut hist, Algo::RandomX, 1);
            }
            let next = target(add(&mut hist, Algo::Sha256d, 1).bits);
            // Même borne que le consensus, après arrondi au format compact.
            assert!(next >= target(previous.div_u64(6).mul_u64(5).to_compact()));
            assert!(next <= previous);
            previous = next;
        }
        assert!(previous < target(new_limit).div_u64(3));
    }

    #[test]
    fn contextual_header_accepts_easier_bits_only_from_activation() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(2_100)));
        with_randomx(10_100);
        // Cibles regtest pour trouver une preuve SHA-256d pendant le test.
        let old_limit = 0x203f_ffff;
        let new_limit = 0x207f_ffff;
        params::TEST_HARD.with(|c| c.set(Some((10_000, old_limit))));
        params::TEST_EASED.with(|c| c.set(Some((10_300, new_limit))));
        let mut hist = history(10_298, 60, old_limit);
        let early = BlockHeader {
            bits: new_limit,
            time: hist.0.last().unwrap().time + 7_200,
            ..*hist.0.last().unwrap()
        };
        assert_eq!(
            check_header_contextual(&early, 10_299, &mut hist, early.time),
            Err("bad-diffbits")
        );
        add(&mut hist, Algo::Sha256d, 7_200);
        let time = early.time + 7_200;
        let header = next_header(&mut hist, time, 0x2000_0000);
        assert_eq!(header.bits, new_limit);
        assert_eq!(
            check_header_contextual(&header, 10_300, &mut hist, time),
            Ok(())
        );
    }

    #[test]
    fn sha_bits_ignore_randomx_blocks() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        params::TEST_HARD.with(|c| c.set(Some((151, MINIMUM))));
        let mut today = history(150, TARGET_SPACING, 0x1e00_ffff);
        extend(&mut today, 60, 5); // difficulté au-dessus du minimum
        let mut mixed = VecHistory(today.0.clone());
        with_randomx(mixed.height() + 1);
        // Les mêmes blocs SHA-256d, aux mêmes heures, avec et sans blocs RandomX entre eux
        for (i, dt) in [3, 40, 70, 9, 1_300, 2_000, 61, 5, 5, 300]
            .into_iter()
            .enumerate()
        {
            params::TEST_CPU.with(|c| c.set(None));
            let want = extend(&mut today, 1, dt);
            with_randomx(211);
            let first = if i % 3 == 2 { 0 } else { dt / 2 };
            if first > 0 {
                add(&mut mixed, Algo::RandomX, first);
            }
            assert_eq!(add(&mut mixed, Algo::Sha256d, dt - first).bits, want, "{i}");
        }
        assert!(mixed.height() > today.height() + 5 && today.0.last().unwrap().bits != MINIMUM);
    }

    #[test]
    fn algorithms_start_at_their_height() {
        with_randomx(100);
        let sha = Some(Algo::Sha256d);
        assert_eq!(
            [0x2000_0000, RX, 0x2000_0100].map(|v| algo(99, v)),
            [sha; 3]
        );
        let after = [
            0x2000_0000,
            0x3fff_e000,
            RX,
            0x3fff_e200,
            0x2000_0100,
            0x2000_0300,
        ];
        let rx = Some(Algo::RandomX);
        assert_eq!(after.map(|v| algo(100, v)), [sha, sha, rx, rx, None, None]);
        let mut hist = history(98, TARGET_SPACING, 0x207f_ffff);
        assert_eq!(
            required_bits_of(&mut hist, 98, T0, Algo::RandomX),
            Err("bad-algo")
        );
    }

    #[test]
    fn never_two_randomx_blocks_in_a_row() {
        params::TEST_CPU.with(|c| c.set(Some((21, 0x207f_ffff))));
        let mut hist = history(20, TARGET_SPACING, 0x207f_ffff);
        let header = |hist: &mut VecHistory, version: i32, dt: u32| {
            let (prev, p) = (hist.height(), *hist.0.last().unwrap());
            let time = p.time + dt;
            let kind = algo(prev + 1, version).unwrap_or(Algo::Sha256d);
            let mut h = BlockHeader {
                version,
                prev_block: p.hash(),
                merkle_root: [7; 32],
                time,
                bits: required_bits_of(hist, prev, time, kind).map_or(0x207f_ffff, |b| b.0),
                nonce: 0,
            };
            let seed = hist.0[0].hash();
            let good = |h: &BlockHeader| match kind {
                Algo::RandomX => randomx::check(h, &seed).unwrap(),
                Algo::Sha256d => h.check_pow(),
            };
            while !good(&h) {
                h.nonce += 1;
            }
            h
        };
        let check = |hist: &mut VecHistory, h: &BlockHeader| {
            check_header_contextual(h, hist.height() + 1, hist, h.time)
        };
        let h = header(&mut hist, RX, 60);
        assert_eq!(check(&mut hist, &h), Ok(()));
        // Une preuve SHA-256d ne suffit pas à un bloc RandomX
        let seed = hist.0[0].hash();
        let mut lie = h;
        while !lie.check_pow() || randomx::check(&lie, &seed).unwrap() {
            lie.nonce += 1;
        }
        assert_eq!(check(&mut hist, &lie), Err("high-hash"));
        hist.0.push(h);
        let twice = header(&mut hist, RX, 60);
        assert_eq!(check(&mut hist, &twice), Err("randomx-twice"));
        let other = header(&mut hist, 0x2000_0400, 60);
        assert_eq!(check(&mut hist, &other), Err("bad-algo"));
        for version in [0x2000_0000, RX] {
            let h = header(&mut hist, version, 60);
            assert_eq!(check(&mut hist, &h), Ok(()));
            hist.0.push(h);
        }
    }

    #[test]
    fn randomx_difficulty_follows_the_time_of_its_turn() {
        with_randomx(21);
        let start = |dt: u32| {
            let mut hist = history(20, TARGET_SPACING, 0x207f_ffff);
            assert_eq!(
                add(&mut hist, Algo::RandomX, 60).bits,
                RX_LIMIT,
                "le premier"
            );
            add(&mut hist, Algo::Sha256d, 500);
            // Difficulté bien au-dessus du minimum
            for _ in 0..30 {
                add(&mut hist, Algo::RandomX, 1);
                add(&mut hist, Algo::Sha256d, 3_000);
            }
            let hard = add(&mut hist, Algo::RandomX, dt).bits;
            add(&mut hist, Algo::Sha256d, 3_000);
            (hist, target(hard))
        };
        let next = |hist: &mut VecHistory| target(add(hist, Algo::RandomX, 1).bits);
        let near =
            |a: U256, b: U256| a > b.mul_u64(99).div_u64(100) && a < b.mul_u64(101).div_u64(100);
        let (mut hist, hard) = start(60);
        assert!(hard < target(RX_LIMIT).div_u64(4), "{hard:?}");
        assert!(near(next(&mut hist), hard), "une minute : rien ne change");
        let (mut hist, hard) = start(660);
        assert!(
            near(next(&mut hist), hard.mul_u64(2)),
            "dix minutes de trop : deux fois plus facile"
        );
        // Le temps passé à attendre un bloc SHA-256d ne compte pas, plusieurs blocs SHA-256d si
        let (mut hist, _) = start(60);
        add(&mut hist, Algo::Sha256d, 300);
        let slow = target(add(&mut hist, Algo::RandomX, 360).bits);
        add(&mut hist, Algo::Sha256d, 10);
        assert!(near(next(&mut hist), slow.mul_u64(2)));
        // Longtemps sans processeur : retour au minimum
        let (mut hist, _) = start(60);
        for _ in 0..60 {
            add(&mut hist, Algo::Sha256d, 1);
        }
        assert_eq!(add(&mut hist, Algo::RandomX, 1).bits, RX_LIMIT);
    }

    #[test]
    fn rescue_counts_from_the_turn() {
        with_randomx(21);
        let mut hist = history(20, TARGET_SPACING, 0x207f_ffff);
        for _ in 0..40 {
            add(&mut hist, Algo::RandomX, 1);
            add(&mut hist, Algo::Sha256d, 3_000);
        }
        let (h, t) = (hist.height(), hist.0.last().unwrap().time);
        add(&mut hist, Algo::Sha256d, 700); // ne relance pas l'attente
        let bits = |hist: &mut VecHistory, h: u32, after: u32| {
            required_bits_of(hist, h, t + after, Algo::RandomX).unwrap()
        };
        let base = bits(&mut hist, h, 701).0;
        for (after, times) in [(1_200, 1), (1_201, 2), (1_799, 2), (1_800, 4), (2_400, 8)] {
            let (now, from, to) = bits(&mut hist, h + 1, after);
            assert_eq!(target(now), target(base).mul_u64(times), "{after}");
            assert!((from..=to).contains(&(t + after)));
            assert_ne!(bits(&mut hist, h + 1, to + 1 - t).0, now);
            assert!(from == 0 || bits(&mut hist, h + 1, from - 1 - t).0 != now);
        }
    }

    #[test]
    fn a_failed_read_accuses_no_randomx_block() {
        with_randomx(100);
        let mut hist = history(120, TARGET_SPACING, 0x207f_ffff);
        hist.0.truncate(110);
        for algo in [Algo::Sha256d, Algo::RandomX] {
            let bits = required_bits_of(&mut hist, 120, T0, algo);
            assert!(matches!(bits, Err(UNREADABLE) | Ok((0, ..))), "{bits:?}");
        }
    }

    #[test]
    fn asert_timestamp_rules() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        let mut hist = history(120, TARGET_SPACING, 0x1f00_ffff);
        let last = hist.0[120].time;
        let mut check = |time: u32, now: u32| {
            let h = next_header(&mut hist, time, 0x2000_0000);
            check_header_contextual(&h, 121, &mut hist, now)
        };
        assert_eq!(check(last, last), Err("time-too-old"));
        assert_eq!(check(last + 1, last), Ok(()));
        assert_eq!(check(last + 120, last), Ok(()));
        assert_eq!(check(last + 121, last), Err("time-too-new"));
        assert_eq!(min_time(&mut hist, 120), last + 1);
        // Avant l'activation : règles d'origine.
        assert_eq!(min_time(&mut hist, 90), hist.0[85].time + 1);
    }

    #[test]
    fn rescue_window_matches_the_bits() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(101)));
        let mut hist = history(120, TARGET_SPACING, 0x1f00_ffff);
        let prev = hist.0[120].time;
        let base = required_bits(&mut hist, 120, prev + 1);
        for after in [0, 1, 1200, 1201, 1799, 1800, 2399, 2400, 7000] {
            let (bits, from, to) = required_bits_until(&mut hist, 120, prev + after);
            assert!((from..=to).contains(&(prev + after)));
            assert_eq!(required_bits(&mut hist, 120, to), bits, "{after}");
            assert_ne!(required_bits(&mut hist, 120, to + 1), bits, "{after}");
            if from > 0 {
                assert_eq!(required_bits(&mut hist, 120, from), bits, "{after}");
                assert_ne!(required_bits(&mut hist, 120, from - 1), bits, "{after}");
            }
        }
        let late = target(required_bits(&mut hist, 120, prev + 1800));
        assert_eq!(late, target(base).mul_u64(4));
        // Un en-tête qui prend le secours trop tôt est refusé.
        let mut h = next_header(&mut hist, prev + 60, 0x2000_0000);
        h.bits = required_bits(&mut hist, 120, prev + 1300);
        assert_eq!(
            check_header_contextual(&h, 121, &mut hist, prev + 60),
            Err("bad-diffbits")
        );
    }
}
