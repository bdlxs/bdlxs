//! Preuve de travail sha256d, arithmétique `U256` (`arith_uint256`) et historique d'en-têtes.

use crate::header::{BlockHeader, Hash256};
use crate::store::HeaderStore;
use std::cmp::Ordering;

/// Hash PoW d'un en-tête : sha256d.
pub fn pow_hash(header: &BlockHeader) -> Hash256 {
    header.hash()
}

/// Vérifie le PoW d'un en-tête (`CheckProofOfWork`).
pub fn check_pow(header: &BlockHeader) -> bool {
    header.check_pow()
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

    pub fn not(self) -> Self {
        U256([!self.0[0], !self.0[1], !self.0[2], !self.0[3]])
    }

    /// Soustraction modulo 2^256.
    pub fn wrapping_sub(self, other: Self) -> Self {
        self.add(other.not()).add(U256([1, 0, 0, 0]))
    }

    /// Division entière (division longue bit à bit). `rhs` non nul.
    pub fn div(self, rhs: Self) -> Self {
        assert!(rhs != U256::ZERO);
        let mut quotient = U256::ZERO;
        let mut rem = U256::ZERO;
        for i in (0..256).rev() {
            let carry = rem.0[3] >> 63;
            rem.shl_bits(1);
            if (self.0[i / 64] >> (i % 64)) & 1 == 1 {
                rem.0[0] |= 1;
            }
            if carry == 1 || rem >= rhs {
                rem = rem.wrapping_sub(rhs);
                quotient.0[i / 64] |= 1 << (i % 64);
            }
        }
        quotient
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
        use crate::store::HeaderSink;
        HeaderSink::height(self)
    }

    fn header_at(&mut self, height: u32) -> Option<BlockHeader> {
        HeaderStore::header_at(self, height).ok().flatten()
    }

    fn median_time_past(&mut self, height: u32) -> u32 {
        HeaderStore::median_time_past(self, height).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::compact_to_target;

    #[test]
    fn u256_compact_roundtrip() {
        for bits in [0x1d00_ffffu32, 0x1b04_b0ed, 0x207f_ffff] {
            let u = U256::from_compact(bits);
            assert_eq!(u.to_compact(), bits);
            assert_eq!(compact_to_target(bits).unwrap(), u.to_be_bytes());
        }
    }
}
