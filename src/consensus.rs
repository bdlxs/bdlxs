//! Règles de consensus de la monnaie : version des blocs, difficulté LWMA-1 réajustée à
//! chaque bloc, horodatage, BIP34 et récompense.

use crate::block::Block;
use crate::header::BlockHeader;
use crate::params::{self, LWMA_WINDOW, MAX_FUTURE_BLOCK_TIME, TARGET_SPACING};
use crate::pow::{HeaderHistory, U256};

/// Récompense maximale du bloc `height` : subvention + frais.
pub fn block_reward(height: u32, fees: i64) -> i64 {
    params::block_subsidy(height) + fees
}

/// Bits du bloc qui suit `prev_height` : LWMA-1 (zawy12) sur les `LWMA_WINDOW` derniers
/// intervalles, chacun plafonné à 6 × `TARGET_SPACING`. `start_bits` tant que la fenêtre
/// n'est pas remplie ; jamais plus facile que `pow_limit_bits`.
pub fn next_bits<H: HeaderHistory>(history: &mut H, prev_height: u32) -> u32 {
    let p = params::chain();
    let n = LWMA_WINDOW;
    if prev_height < n {
        return p.start_bits;
    }
    let limit = U256::from_compact(p.pow_limit_bits);
    let t = TARGET_SPACING as i64;
    let k = (n as i64) * (n as i64 + 1) * t / 2;
    let first = prev_height - n;
    let Some(start) = history.header_at(first) else {
        return p.start_bits;
    };
    let mut prev_time = start.time as i64;
    let mut weighted: i64 = 0;
    let mut avg_target = U256::ZERO;
    for (j, h) in (first + 1..=prev_height).enumerate() {
        let Some(hdr) = history.header_at(h) else {
            return p.start_bits;
        };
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
        return p.pow_limit_bits;
    }
    let next = scaled.mul_u64(weighted);
    if next > limit {
        p.pow_limit_bits
    } else {
        next.to_compact()
    }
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
    if header.bits != next_bits(history, prev) {
        return Err("bad-diffbits");
    }
    if !header.check_pow() {
        return Err("high-hash");
    }
    if header.time <= history.median_time_past(prev) {
        return Err("time-too-old");
    }
    if header.time > now.saturating_add(MAX_FUTURE_BLOCK_TIME) {
        return Err("time-too-new");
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
            bits: next_bits(hist, prev),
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
}
