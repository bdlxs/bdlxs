//! Preuve de travail (scrypt, sha256d, MinotaurX), arithmétique `U256` (`arith_uint256`)
//! et recalculs de difficulté (LTC, DarkGravityWave, LWMA-3, Hive 1.0/1.1/1.2).

use crate::header::{compact_to_target, hex_to_be, BlockHeader, Hash256, PowKind};
use crate::params::{self, Bip9Deployment};
use crate::store::HeaderStore;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;

/// Calcule le hash Minotaur (classique si `minotaurx == false`) ou MinotaurX (`true`).
/// Retourne le hash en ordre interne (little-endian), comme `uint256` en C++.
pub fn minotaur_hash(_data: &[u8], _minotaurx: bool) -> Hash256 {
    unimplemented!("MinotaurX retiré")
}

// ---------------------------------------------------------------------------------------------
// scrypt(N=1024, r=1, p=1) — pour les blocs Litecoin d'avant le fork LCC
// ---------------------------------------------------------------------------------------------

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_pad = [0u8; 64];
    if key.len() > 64 {
        k_pad[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_pad[i];
        opad[i] ^= k_pad[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn pbkdf2_sha256(pass: &[u8], salt: &[u8], out: &mut [u8]) {
    let mut block_idx = 1u32;
    for chunk in out.chunks_mut(32) {
        let mut msg = Vec::with_capacity(salt.len() + 4);
        msg.extend_from_slice(salt);
        msg.extend_from_slice(&block_idx.to_be_bytes());
        let u = hmac_sha256(pass, &msg);
        chunk.copy_from_slice(&u[..chunk.len()]);
        block_idx += 1;
    }
}

#[inline]
fn salsa20_8_core(b: &mut [u32; 16]) {
    let mut x = *b;
    macro_rules! r {
        ($a:expr, $b:expr, $c:expr, $d:expr) => {
            x[$b] ^= x[$a].wrapping_add(x[$d]).rotate_left(7);
            x[$c] ^= x[$b].wrapping_add(x[$a]).rotate_left(9);
            x[$d] ^= x[$c].wrapping_add(x[$b]).rotate_left(13);
            x[$a] ^= x[$d].wrapping_add(x[$c]).rotate_left(18);
        };
    }
    for _ in 0..4 {
        r!(0, 4, 8, 12);
        r!(5, 9, 13, 1);
        r!(10, 14, 2, 6);
        r!(15, 3, 7, 11);
        r!(0, 1, 2, 3);
        r!(5, 6, 7, 4);
        r!(10, 11, 8, 9);
        r!(15, 12, 13, 14);
    }
    for i in 0..16 {
        b[i] = b[i].wrapping_add(x[i]);
    }
}

#[inline]
fn scrypt_block_mix(b: &mut [u32; 32]) {
    let mut x = [0u32; 16];
    x.copy_from_slice(&b[16..32]);
    let mut out = [0u32; 32];
    for i in 0..2 {
        for j in 0..16 {
            x[j] ^= b[i * 16 + j];
        }
        salsa20_8_core(&mut x);
        out[i * 16..(i + 1) * 16].copy_from_slice(&x);
    }
    *b = out;
}

/// `scrypt_1024_1_1_256` sur un en-tête de 80 octets, ordre interne (LE).
pub fn scrypt_1024_1_1_256(input: &[u8; 80]) -> Hash256 {
    let mut b_bytes = [0u8; 128];
    pbkdf2_sha256(input, input, &mut b_bytes);

    let mut x = [0u32; 32];
    for i in 0..32 {
        x[i] = u32::from_le_bytes(b_bytes[4 * i..4 * i + 4].try_into().unwrap());
    }

    let mut v = vec![[0u32; 32]; 1024];
    for slot in v.iter_mut() {
        *slot = x;
        scrypt_block_mix(&mut x);
    }
    for _ in 0..1024 {
        let j = (x[16] & 1023) as usize;
        for k in 0..32 {
            x[k] ^= v[j][k];
        }
        scrypt_block_mix(&mut x);
    }
    for i in 0..32 {
        b_bytes[4 * i..4 * i + 4].copy_from_slice(&x[i].to_le_bytes());
    }
    let mut out = [0u8; 32];
    pbkdf2_sha256(input, &b_bytes, &mut out);
    out
}

/// Hash PoW d'un en-tête selon `pow_kind()` (`CBlockHeader::GetPoWHash`).
pub fn pow_hash(header: &BlockHeader) -> Hash256 {
    match header.pow_kind() {
        PowKind::Sha256d => header.hash(),
        PowKind::Scrypt => scrypt_1024_1_1_256(&header.serialize()),
        PowKind::MinotaurX => minotaur_hash(&header.serialize(), true),
        PowKind::Hive | PowKind::Invalid => [0xff; 32],
    }
}

/// Vérifie le PoW d'un en-tête non-Hive (`CheckProofOfWork`).
pub fn check_pow(header: &BlockHeader) -> bool {
    let kind = header.pow_kind();
    let limit_hex = match kind {
        PowKind::Scrypt => params::POW_LIMIT_LTC,
        PowKind::Sha256d => params::POW_LIMIT_SHA256D,
        PowKind::MinotaurX => params::POW_LIMIT_MINOTAURX,
        PowKind::Hive | PowKind::Invalid => return false,
    };
    let Some(target) = compact_to_target(header.bits) else {
        return false;
    };
    if target > hex_to_be(limit_hex) {
        return false;
    }
    let mut h = pow_hash(header);
    h.reverse(); // interne (LE) -> big-endian
    h <= target
}

// ---------------------------------------------------------------------------------------------
// Arithmétique 256 bits (arith_uint256)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct U256(pub [u64; 4]); // little-endian limbs

impl U256 {
    pub const ZERO: U256 = U256([0; 4]);

    pub fn from_be_bytes(b: [u8; 32]) -> Self {
        let mut limbs = [0u64; 4];
        for i in 0..4 {
            let start = 24 - i * 8;
            limbs[i] = u64::from_be_bytes(b[start..start + 8].try_into().unwrap());
        }
        U256(limbs)
    }

    pub fn to_be_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let start = 24 - i * 8;
            out[start..start + 8].copy_from_slice(&self.0[i].to_be_bytes());
        }
        out
    }

    pub fn from_compact(bits: u32) -> Self {
        let size = (bits >> 24) as usize;
        let word = bits & 0x007f_ffff;
        let mut r = if size <= 3 {
            U256([((word >> (8 * (3 - size))) as u64), 0, 0, 0])
        } else {
            let mut u = U256([word as u64, 0, 0, 0]);
            u.shl_bits(8 * (size - 3));
            u
        };
        if word != 0 && (bits & 0x0080_0000 != 0) {
            r = Self::ZERO;
        }
        r
    }

    pub fn to_compact(self) -> u32 {
        let mut size = (self.bits() + 7) / 8;
        let mut compact: u32 = if size <= 3 {
            ((self.0[0] as u32) << (8 * (3 - size))) & 0x00ff_ffff
        } else {
            let mut u = self;
            u.shr_bits(8 * (size - 3));
            (u.0[0] as u32) & 0x00ff_ffff
        };
        if compact & 0x0080_0000 != 0 {
            compact >>= 8;
            size += 1;
        }
        compact |= (size as u32) << 24;
        compact
    }

    pub fn bits(&self) -> usize {
        for pos in (0..4).rev() {
            if self.0[pos] != 0 {
                return pos * 64 + (64 - self.0[pos].leading_zeros() as usize);
            }
        }
        0
    }

    pub fn shl_bits(&mut self, shift: usize) {
        if shift >= 256 {
            self.0 = [0; 4];
            return;
        }
        let words = shift / 64;
        let bits = shift % 64;
        let mut res = [0u64; 4];
        for i in 0..4 {
            if i + words < 4 {
                res[i + words] |= self.0[i] << bits;
            }
            if bits != 0 && i + words + 1 < 4 {
                res[i + words + 1] |= self.0[i] >> (64 - bits);
            }
        }
        self.0 = res;
    }

    pub fn shr_bits(&mut self, shift: usize) {
        if shift >= 256 {
            self.0 = [0; 4];
            return;
        }
        let words = shift / 64;
        let bits = shift % 64;
        let mut res = [0u64; 4];
        for i in words..4 {
            res[i - words] |= self.0[i] >> bits;
            if bits != 0 && i > words {
                res[i - words - 1] |= self.0[i] << (64 - bits);
            }
        }
        self.0 = res;
    }

    pub fn add(self, other: Self) -> Self {
        let mut res = [0u64; 4];
        let mut carry = 0u128;
        for i in 0..4 {
            let s = self.0[i] as u128 + other.0[i] as u128 + carry;
            res[i] = s as u64;
            carry = s >> 64;
        }
        U256(res)
    }

    pub fn mul_u64(self, rhs: u64) -> Self {
        let mut res = [0u64; 4];
        let mut carry = 0u128;
        for i in 0..4 {
            let p = self.0[i] as u128 * rhs as u128 + carry;
            res[i] = p as u64;
            carry = p >> 64;
        }
        U256(res)
    }

    pub fn div_u64(self, rhs: u64) -> Self {
        assert!(rhs != 0);
        let mut res = [0u64; 4];
        let mut rem = 0u128;
        for i in (0..4).rev() {
            let cur = (rem << 64) | self.0[i] as u128;
            res[i] = (cur / rhs as u128) as u64;
            rem = cur % rhs as u128;
        }
        U256(res)
    }
}

impl Ord for U256 {
    fn cmp(&self, other: &Self) -> Ordering {
        for i in (0..4).rev() {
            match self.0[i].cmp(&other.0[i]) {
                Ordering::Equal => continue,
                ord => return ord,
            }
        }
        Ordering::Equal
    }
}

impl PartialOrd for U256 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------------------------
// Historique d'en-têtes et état BIP9
// ---------------------------------------------------------------------------------------------

pub trait HeaderHistory {
    fn height(&self) -> u32;
    fn header_at(&mut self, height: u32) -> Option<BlockHeader>;
    fn median_time_past(&mut self, height: u32) -> u32 {
        let count = (height + 1).min(11);
        let mut times = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Some(h) = self.header_at(height - i) {
                times.push(h.time);
            }
        }
        times.sort_unstable();
        times[times.len() / 2]
    }
}

impl HeaderHistory for HeaderStore {
    fn height(&self) -> u32 {
        use crate::sync::HeaderSink;
        HeaderSink::height(self)
    }

    fn header_at(&mut self, height: u32) -> Option<BlockHeader> {
        HeaderStore::header_at(self, height).ok().flatten()
    }

    fn median_time_past(&mut self, height: u32) -> u32 {
        HeaderStore::median_time_past(self, height).unwrap_or(0)
    }
}

/// État BIP9 simplifié (`THRESHOLD_ACTIVE` à la hauteur `prev_height`, c.-à-d. pour le bloc `prev_height + 1`).
pub fn bip9_active<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    dep: Bip9Deployment,
) -> bool {
    let period = params::MINER_CONFIRMATION_WINDOW;
    let threshold = params::RULE_CHANGE_ACTIVATION_THRESHOLD;
    // Aligne sur la fin de période précédente (height + 1 multiple de period).
    let mut state_defined = true;
    let mut state_started = false;
    let mut state_locked_in = false;

    let max_period_end = ((prev_height + 1) / period) * period;
    let mut p_end = period;
    while p_end <= max_period_end {
        let check_h = p_end - 1;
        let mtp = history.median_time_past(check_h) as i64;
        if state_defined {
            if mtp >= dep.timeout {
                return false;
            }
            if mtp >= dep.start_time {
                state_defined = false;
                state_started = true;
            }
        } else if state_started {
            if mtp >= dep.timeout {
                return false;
            }
            let mut count = 0u32;
            for h in (p_end - period)..p_end {
                if let Some(hdr) = history.header_at(h) {
                    if (hdr.version & 0xE000_0000_u32 as i32) == 0x2000_0000
                        && ((hdr.version >> dep.bit) & 1) != 0
                    {
                        count += 1;
                    }
                }
            }
            if count >= threshold {
                state_started = false;
                state_locked_in = true;
            }
        } else if state_locked_in {
            return true;
        }
        p_end += period;
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Calculs de difficulté (`pow.cpp`)
// ---------------------------------------------------------------------------------------------

pub fn next_work_required_ltc<H: HeaderHistory>(
    history: &mut H,
    prev_height: u32,
    last: &BlockHeader,
) -> u32 {
    let interval = params::DIFFICULTY_ADJUSTMENT_INTERVAL;
    if (prev_height + 1) % interval != 0 {
        return last.bits;
    }
    let blocks_to_go_back = if prev_height + 1 != interval {
        interval
    } else {
        interval - 1
    };
    let first_h = prev_height.saturating_sub(blocks_to_go_back);
    let first = history.header_at(first_h).unwrap_or(*last);

    let mut actual_timespan = last.time as i64 - first.time as i64;
    let target = params::POW_TARGET_TIMESPAN as i64;
    actual_timespan = actual_timespan.clamp(target / 4, target * 4);

    let limit = U256::from_be_bytes(hex_to_be(params::POW_LIMIT_LTC));
    let mut new_target = U256::from_compact(last.bits)
        .mul_u64(actual_timespan as u64)
        .div_u64(target as u64);
    if new_target > limit {
        new_target = limit;
    }
    new_target.to_compact()
}

pub fn dark_gravity_wave<H: HeaderHistory>(history: &mut H, mut prev_h: u32, hive_11: bool) -> u32 {
    let limit = U256::from_be_bytes(hex_to_be(params::POW_LIMIT_SHA));
    let past_blocks = 24u32;

    if hive_11 {
        while let Some(hdr) = history.header_at(prev_h) {
            if hdr.nonce != params::HIVE_NONCE_MARKER || prev_h == 0 {
                break;
            }
            prev_h -= 1;
        }
    }
    if prev_h < params::LAST_SCRYPT_BLOCK + past_blocks {
        return limit.to_compact();
    }

    let last_pow_time = history.header_at(prev_h).map(|h| h.time).unwrap_or(0);
    let mut cur_h = prev_h;
    let mut avg = U256::ZERO;
    let mut oldest_time = last_pow_time;

    for count in 1..=past_blocks {
        while let Some(hdr) = history.header_at(cur_h) {
            if hdr.nonce != params::HIVE_NONCE_MARKER || cur_h == 0 {
                break;
            }
            cur_h -= 1;
        }
        let hdr = history.header_at(cur_h).unwrap();
        oldest_time = hdr.time;
        let t = U256::from_compact(hdr.bits);
        if count == 1 {
            avg = t;
        } else {
            avg = avg.mul_u64(count as u64).add(t).div_u64((count + 1) as u64);
        }
        if count != past_blocks && cur_h > 0 {
            cur_h -= 1;
        }
    }

    let mut actual = last_pow_time as i64 - oldest_time as i64;
    let target = (past_blocks * params::POW_TARGET_SPACING) as i64;
    actual = actual.clamp(target / 3, target * 3);

    let mut new_t = avg.mul_u64(actual as u64).div_u64(target as u64);
    if new_t > limit {
        new_t = limit;
    }
    new_t.to_compact()
}

pub fn next_work_required_lwma<H: HeaderHistory>(
    history: &mut H,
    prev_h: u32,
    pow_kind: PowKind,
) -> u32 {
    let limit_hex = match pow_kind {
        PowKind::Sha256d => params::POW_LIMIT_SHA256D,
        PowKind::MinotaurX => params::POW_LIMIT_MINOTAURX,
        _ => return 0,
    };
    let limit = U256::from_be_bytes(hex_to_be(limit_hex));
    let t_spacing = (params::POW_TARGET_SPACING * 2) as i64;
    let n = params::LWMA_AVERAGING_WINDOW as i64;
    let k = (n * (n + 1) * t_spacing / 2) as u64;

    if (prev_h as i64) < n {
        return limit.to_compact();
    }

    let mut wanted: Vec<BlockHeader> = Vec::with_capacity(n as usize);
    let mut cur_h = prev_h;
    loop {
        let Some(hdr) = history.header_at(cur_h) else {
            return limit.to_compact();
        };
        if hdr.version >= params::VERSION_SHA256_ONLY {
            return limit.to_compact();
        }
        if hdr.nonce != params::HIVE_NONCE_MARKER && hdr.pow_kind() == pow_kind {
            wanted.push(hdr);
            if wanted.len() == n as usize {
                break;
            }
        }
        if cur_h == 0 {
            return limit.to_compact();
        }
        cur_h -= 1;
    }

    let mut prev_time = wanted.last().unwrap().time as i64;
    let mut sum_weighted_solvetimes: i64 = 0;
    let mut j: i64 = 0;
    let mut avg_target = U256::ZERO;

    for hdr in wanted.iter().rev() {
        let this_time = if (hdr.time as i64) > prev_time {
            hdr.time as i64
        } else {
            prev_time + 1
        };
        let solvetime = (this_time - prev_time).min(6 * t_spacing);
        prev_time = this_time;
        j += 1;
        sum_weighted_solvetimes += solvetime * j;
        let target = U256::from_compact(hdr.bits);
        avg_target = avg_target.add(target.div_u64(n as u64).div_u64(k));
    }

    let mut next_target = avg_target.mul_u64(sum_weighted_solvetimes as u64);
    if next_target > limit {
        next_target = limit;
    }
    next_target.to_compact()
}

pub fn next_hive_work_required<H: HeaderHistory>(
    history: &mut H,
    prev_h: u32,
    hive_11: bool,
    minotaurx: bool,
) -> u32 {
    let limit = U256::from_be_bytes(hex_to_be(params::POW_LIMIT_HIVE));
    if minotaurx || hive_11 {
        let mut bee_target = U256::ZERO;
        let mut hive_count = 0u32;
        let mut total_count = 0u32;
        let mut cur_h = prev_h;
        while hive_count < params::HIVE_DIFFICULTY_WINDOW && cur_h > 0 {
            if !minotaurx && cur_h < params::MIN_HIVE_CHECK_BLOCK {
                break;
            }
            if minotaurx
                && !bip9_active(
                    history,
                    cur_h.saturating_sub(1),
                    params::DEPLOYMENT_MINOTAURX,
                )
            {
                break;
            }
            if let Some(hdr) = history.header_at(cur_h) {
                if hdr.nonce == params::HIVE_NONCE_MARKER {
                    bee_target = bee_target.add(U256::from_compact(hdr.bits));
                    hive_count += 1;
                }
            }
            total_count += 1;
            cur_h -= 1;
        }
        if (minotaurx && hive_count < params::HIVE_DIFFICULTY_WINDOW) || hive_count == 0 {
            return limit.to_compact();
        }
        bee_target = bee_target.div_u64(hive_count as u64);
        let target_total = hive_count * params::HIVE_BLOCK_SPACING_TARGET;
        bee_target = bee_target
            .mul_u64(total_count as u64)
            .div_u64(target_total as u64);
        if bee_target > limit {
            bee_target = limit;
        }
        return bee_target.to_compact();
    }

    // Hive 1.0 (EMA)
    let mut num_pow = 0u32;
    let mut cur_h = prev_h;
    let mut bee_target = loop {
        if cur_h == 0 || cur_h < params::MIN_HIVE_CHECK_BLOCK {
            return limit.to_compact();
        }
        if let Some(hdr) = history.header_at(cur_h) {
            if hdr.nonce == params::HIVE_NONCE_MARKER {
                break U256::from_compact(hdr.bits);
            }
        }
        cur_h -= 1;
        num_pow += 1;
    };
    if num_pow == 0 {
        return 0;
    }
    let interval = params::HIVE_TARGET_ADJUST_AGGRESSION / params::HIVE_BLOCK_SPACING_TARGET;
    let num = (interval - 1) * params::HIVE_BLOCK_SPACING_TARGET + num_pow * 2;
    let den = (interval + 1) * params::HIVE_BLOCK_SPACING_TARGET;
    bee_target = bee_target.mul_u64(num as u64).div_u64(den as u64);
    if bee_target > limit {
        bee_target = limit;
    }
    bee_target.to_compact()
}

/// Calcule les `bits` attendus pour un bloc `header` succédant à `prev_h`.
pub fn expected_bits<H: HeaderHistory>(history: &mut H, prev_h: u32, header: &BlockHeader) -> u32 {
    let minotaurx = bip9_active(history, prev_h, params::DEPLOYMENT_MINOTAURX);
    let hive_11 = bip9_active(history, prev_h, params::DEPLOYMENT_HIVE_1_1);
    if header.nonce == params::HIVE_NONCE_MARKER {
        return next_hive_work_required(history, prev_h, hive_11, minotaurx);
    }
    if minotaurx {
        return next_work_required_lwma(history, prev_h, header.pow_kind());
    }
    if prev_h >= params::LAST_SCRYPT_BLOCK {
        return dark_gravity_wave(history, prev_h, hive_11);
    }
    let last = history.header_at(prev_h).unwrap();
    next_work_required_ltc(history, prev_h, &last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::internal_to_hex;

    #[test]
    fn scrypt_genesis_hash_is_below_target() {
        let g = BlockHeader::genesis();
        assert!(check_pow(&g));
    }

    #[test]
    fn u256_compact_roundtrip() {
        let bits = 0x1e0f_fff0;
        let u = U256::from_compact(bits);
        assert_eq!(u.to_compact(), bits);
        let be = u.to_be_bytes();
        assert_eq!(compact_to_target(bits).unwrap(), be);
        let g_hex = internal_to_be_hex(&BlockHeader::genesis().hash());
        assert_eq!(g_hex, params::GENESIS_HASH);
    }

    fn internal_to_be_hex(h: &Hash256) -> String {
        internal_to_hex(h)
    }
}
