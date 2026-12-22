//! En-tête de bloc (80 octets) : sérialisation, hash sha256d et contrôle de PoW.
//! Fidèle à `CBlockHeader` de Bitcoin.

use crate::params;
use sha2::{Digest, Sha256};

pub type Hash256 = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHeader {
    pub version: i32,
    pub prev_block: Hash256, // ordre « interne » (little-endian), comme sur le réseau
    pub merkle_root: Hash256, // idem
    pub time: u32,
    pub bits: u32,
    pub nonce: u32,
}

pub fn sha256d(data: &[u8]) -> Hash256 {
    let first = Sha256::digest(data);
    let second = Sha256::digest(first);
    second.into()
}

impl BlockHeader {
    pub fn genesis() -> Self {
        BlockHeader {
            version: params::VERSION_TOP_BITS as i32,
            prev_block: [0u8; 32],
            merkle_root: hex_to_internal(params::chain().genesis_merkle_root),
            time: params::chain().genesis_time,
            bits: params::chain().genesis_bits,
            nonce: params::chain().genesis_nonce,
        }
    }

    pub fn serialize(&self) -> [u8; 80] {
        let mut b = [0u8; 80];
        b[0..4].copy_from_slice(&self.version.to_le_bytes());
        b[4..36].copy_from_slice(&self.prev_block);
        b[36..68].copy_from_slice(&self.merkle_root);
        b[68..72].copy_from_slice(&self.time.to_le_bytes());
        b[72..76].copy_from_slice(&self.bits.to_le_bytes());
        b[76..80].copy_from_slice(&self.nonce.to_le_bytes());
        b
    }

    pub fn deserialize(b: &[u8; 80]) -> Self {
        let mut prev = [0u8; 32];
        let mut merkle = [0u8; 32];
        prev.copy_from_slice(&b[4..36]);
        merkle.copy_from_slice(&b[36..68]);
        BlockHeader {
            version: i32::from_le_bytes(b[0..4].try_into().unwrap()),
            prev_block: prev,
            merkle_root: merkle,
            time: u32::from_le_bytes(b[68..72].try_into().unwrap()),
            bits: u32::from_le_bytes(b[72..76].try_into().unwrap()),
            nonce: u32::from_le_bytes(b[76..80].try_into().unwrap()),
        }
    }

    /// Identifiant du bloc (sha256d de l'en-tête), ordre interne.
    pub fn hash(&self) -> Hash256 {
        sha256d(&self.serialize())
    }

    pub fn hash_hex(&self) -> String {
        internal_to_hex(&self.hash())
    }

    /// Contrôle PoW sha256d : hash <= cible(bits) et cible <= limite du réseau.
    pub fn check_pow(&self) -> bool {
        let target = match compact_to_target(self.bits) {
            Some(t) => t,
            None => return false,
        };
        let Some(limit) = compact_to_target(params::chain().pow_limit_bits) else {
            return false;
        };
        if target > limit {
            return false;
        }
        let mut h = self.hash();
        h.reverse(); // interne (LE) -> big-endian pour comparer
        h <= target
    }
}

/// Décode `nBits` (format compact) en cible big-endian 256 bits.
/// Renvoie `None` si négatif, nul ou en débordement (comme `CheckProofOfWork`).
pub fn compact_to_target(bits: u32) -> Option<[u8; 32]> {
    let exp = (bits >> 24) as usize;
    let mant = bits & 0x007f_ffff;
    if mant == 0 || bits & 0x0080_0000 != 0 {
        return None;
    }
    let mut t = [0u8; 32];
    let m = [(mant >> 16) as u8, (mant >> 8) as u8, mant as u8]; // m2, m1, m0
                                                                 // Indices little-endian du poids de chaque octet de la mantisse :
                                                                 // m2 -> 256^(exp-1), m1 -> 256^(exp-2), m0 -> 256^(exp-3).
    let le = [exp as isize - 1, exp as isize - 2, exp as isize - 3]; // pour m2, m1, m0
    for (byte, idx) in m.iter().zip(le.iter()) {
        if *byte == 0 {
            continue;
        }
        if *idx < 0 {
            continue; // octet décalé sous 256^0 : tronqué (exp < 3)
        }
        if *idx > 31 {
            return None; // débordement
        }
        t[31 - *idx as usize] = *byte;
    }
    Some(t)
}

/// "hash affiché" (big-endian) -> ordre interne (little-endian).
pub fn hex_to_internal(s: &str) -> Hash256 {
    let mut b = hex_to_be(s);
    b.reverse();
    b
}

pub fn hex_to_be(s: &str) -> [u8; 32] {
    assert_eq!(s.len(), 64, "hash hex attendu sur 64 caractères");
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex invalide");
    }
    out
}

pub fn internal_to_hex(h: &Hash256) -> String {
    h.iter().rev().map(|b| format!("{:02x}", b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let g = BlockHeader::genesis();
        assert_eq!(BlockHeader::deserialize(&g.serialize()), g);
    }

    #[test]
    fn compact_bitcoin_genesis() {
        // 0x1d00ffff -> 00000000ffff0000...
        let t = compact_to_target(0x1d00_ffff).unwrap();
        assert_eq!(&t[0..6], &[0, 0, 0, 0, 0xff, 0xff]);
        assert!(t[6..].iter().all(|b| *b == 0));
    }

    #[test]
    fn pow_limit_is_enforced() {
        let mut h = BlockHeader::genesis();
        h.bits = 0x2100_ffff; // cible au-dessus de la limite regtest
        assert!(!h.check_pow());
    }
}
