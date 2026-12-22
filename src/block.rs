//! Blocs complets : parsing, sérialisation, merkle root et contrôles de forme.

use crate::header::{sha256d, BlockHeader, Hash256};
use crate::message::{put_varint, Reader};
use crate::tx::Transaction;
use std::io;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Merkle root avec détection de mutation (CVE-2012-2459), comme `ComputeMerkleRoot`.
pub fn merkle_root(mut hashes: Vec<Hash256>) -> (Hash256, bool) {
    if hashes.is_empty() {
        return ([0u8; 32], false);
    }
    let mut mutated = false;
    while hashes.len() > 1 {
        let mut pos = 0;
        while pos + 1 < hashes.len() {
            if hashes[pos] == hashes[pos + 1] {
                mutated = true;
            }
            pos += 2;
        }
        if hashes.len() % 2 == 1 {
            let last = *hashes.last().unwrap();
            hashes.push(last);
        }
        let mut next = Vec::with_capacity(hashes.len() / 2);
        for pair in hashes.chunks(2) {
            let mut buf = [0u8; 64];
            buf[..32].copy_from_slice(&pair[0]);
            buf[32..].copy_from_slice(&pair[1]);
            next.push(sha256d(&buf));
        }
        hashes = next;
    }
    (hashes[0], mutated)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub header: BlockHeader,
    pub txs: Vec<Transaction>,
}

impl Block {
    pub fn parse(data: &[u8]) -> io::Result<Block> {
        if data.len() < 80 {
            return Err(bad("bloc trop court"));
        }
        let mut raw = [0u8; 80];
        raw.copy_from_slice(&data[..80]);
        let header = BlockHeader::deserialize(&raw);
        let mut r = Reader::new(&data[80..]);
        let n = r.compact_size()?;
        if n as usize > r.remaining() {
            return Err(bad("nombre de transactions absurde"));
        }
        let mut txs = Vec::new();
        for _ in 0..n {
            txs.push(Transaction::parse(&mut r)?);
        }
        if r.remaining() != 0 {
            return Err(bad("octets en trop après le bloc"));
        }
        Ok(Block { header, txs })
    }

    pub fn serialize(&self, with_witness: bool) -> Vec<u8> {
        let mut b = self.header.serialize().to_vec();
        put_varint(&mut b, self.txs.len() as u64);
        for t in &self.txs {
            b.extend_from_slice(&t.serialize(with_witness));
        }
        b
    }

    pub fn compute_merkle_root(&self) -> (Hash256, bool) {
        merkle_root(self.txs.iter().map(|t| t.txid()).collect())
    }

    /// Poids du bloc (`base_size * 3 + total_size`, BIP141).
    pub fn weight(&self) -> usize {
        self.serialize(false).len() * (crate::params::WITNESS_SCALE_FACTOR - 1)
            + self.serialize(true).len()
    }

    /// Vérifie BIP34 (actif dès le bloc 1) : la coinbase commence par l'empilement minimal
    /// de la hauteur. Le genesis (hauteur 0) n'est jamais connecté et en est exempt.
    pub fn check_bip34(&self, height: u32) -> Result<(), &'static str> {
        if height == 0 {
            return Ok(());
        }
        let expected = encode_bip34_height(height);
        let sig = &self.txs[0].inputs[0].script_sig;
        if sig.len() < expected.len() || sig[..expected.len()] != expected[..] {
            return Err("bad-cb-height");
        }
        Ok(())
    }

    /// Contrôles de forme indépendants du contexte (sous-ensemble de `CheckBlock`) :
    /// coinbase en tête et seule, merkle root correcte et non mutée, poids <= 4M.
    pub fn check_basic(&self) -> Result<(), &'static str> {
        if self.txs.is_empty() {
            return Err("bad-blk-length");
        }
        if !self.txs[0].is_coinbase() {
            return Err("bad-cb-missing");
        }
        if self.txs.iter().skip(1).any(|t| t.is_coinbase()) {
            return Err("bad-cb-multiple");
        }
        let (root, mutated) = self.compute_merkle_root();
        if root != self.header.merkle_root {
            return Err("bad-txnmrklroot");
        }
        if mutated {
            return Err("bad-txns-duplicate");
        }
        if self.weight() > crate::params::MAX_BLOCK_WEIGHT {
            return Err("bad-blk-weight");
        }
        self.check_witness_commitment()
    }

    /// BIP141 (SegWit actif dès le genesis) : la dernière sortie `OP_RETURN aa21a9ed…` de la
    /// coinbase engage la racine des wtxid ; sans engagement, aucun témoin n'est permis.
    pub fn check_witness_commitment(&self) -> Result<(), &'static str> {
        const PREFIX: [u8; 6] = [0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed];
        let cb = &self.txs[0];
        let commitment = cb
            .outputs
            .iter()
            .rev()
            .find(|o| o.script_pubkey.len() >= 38 && o.script_pubkey[..6] == PREFIX);
        let Some(out) = commitment else {
            return if self.txs.iter().any(|t| t.has_witness()) {
                Err("unexpected-witness")
            } else {
                Ok(())
            };
        };
        let reserved = match cb.witnesses.first() {
            Some(w) if w.len() == 1 && w[0].len() == 32 => &w[0],
            _ => return Err("bad-witness-nonce-size"),
        };
        let mut wtxids = vec![[0u8; 32]];
        wtxids.extend(self.txs.iter().skip(1).map(|t| t.wtxid()));
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(&merkle_root(wtxids).0);
        buf[32..].copy_from_slice(reserved);
        if sha256d(&buf)[..] != out.script_pubkey[6..38] {
            return Err("bad-witness-merkle-match");
        }
        Ok(())
    }
}

/// Encodage minimal CScript d'une hauteur entière positive pour BIP34.
pub fn encode_bip34_height(height: u32) -> Vec<u8> {
    if height == 0 {
        return vec![0x00];
    }
    if height <= 16 {
        return vec![0x50 + height as u8];
    }
    let mut bytes = Vec::new();
    let mut n = height as u64;
    while n > 0 {
        bytes.push((n & 0xff) as u8);
        n >>= 8;
    }
    if bytes.last().unwrap() & 0x80 != 0 {
        bytes.push(0x00);
    }
    let mut out = Vec::with_capacity(1 + bytes.len());
    out.push(bytes.len() as u8);
    out.extend_from_slice(&bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx::tests::{unhex, GENESIS_TX_HEX};

    /// Bloc genesis Litecoin (en-tête et coinbase) : vecteur de sérialisation.
    fn genesis_block_bytes() -> Vec<u8> {
        let mut b = ltc_genesis_header().serialize().to_vec();
        b.push(1);
        b.extend_from_slice(&unhex(GENESIS_TX_HEX));
        b
    }

    fn ltc_genesis_header() -> BlockHeader {
        BlockHeader {
            version: 1,
            prev_block: [0u8; 32],
            merkle_root: crate::header::hex_to_internal(
                "97ddfbbae6be97fd6cdf3e7ca13232a3afff2353e29badfab7f73011edd4ced9",
            ),
            time: 1_317_972_665,
            bits: 0x1e0f_fff0,
            nonce: 2_084_524_493,
        }
    }

    #[test]
    fn genesis_block_parses_and_checks() {
        let raw = genesis_block_bytes();
        let block = Block::parse(&raw).unwrap();
        assert_eq!(block.header, ltc_genesis_header());
        assert_eq!(block.txs.len(), 1);
        assert_eq!(block.check_basic(), Ok(()));
        assert_eq!(block.serialize(true), raw);
    }

    #[test]
    fn tampered_block_is_rejected() {
        let mut raw = genesis_block_bytes();
        let n = raw.len();
        raw[n - 20] ^= 1; // modifie le script de sortie
        let block = Block::parse(&raw).unwrap();
        assert_eq!(block.check_basic(), Err("bad-txnmrklroot"));
    }

    #[test]
    fn merkle_detects_duplicates() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let (_, m1) = merkle_root(vec![a, b, a]); // dernier dupliqué par construction
        assert!(!m1);
        let (r2, m2) = merkle_root(vec![a, b, a, a]); // paire identique réelle
        assert!(m2);
        let (r3, _) = merkle_root(vec![a, b, a]);
        assert_eq!(r2, r3); // même racine : c'est exactement la malléabilité détectée
    }

    fn segwit_block(commit: bool, cb_witness: Vec<Vec<u8>>) -> Block {
        use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
        let spend = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [7; 32],
                    vout: 0,
                },
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: 1,
                script_pubkey: vec![0x51],
            }],
            witnesses: vec![vec![vec![1; 72], vec![2; 33]]],
            lock_time: 0,
        };
        let mut outputs = vec![TxOut {
            value: 0,
            script_pubkey: vec![0x51],
        }];
        if commit {
            outputs.push(TxOut {
                value: 0,
                script_pubkey: crate::mining::witness_commitment_script(&[spend.clone()]),
            });
        }
        let cb = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: vec![0x51, 0x00],
                sequence: 0xffff_ffff,
            }],
            outputs,
            witnesses: vec![cb_witness],
            lock_time: 0,
        };
        let mut b = Block {
            header: BlockHeader::genesis(),
            txs: vec![cb, spend],
        };
        b.header.merkle_root = b.compute_merkle_root().0;
        b
    }

    #[test]
    fn witness_commitment_enforced() {
        assert_eq!(segwit_block(true, vec![vec![0; 32]]).check_basic(), Ok(()));
        assert_eq!(
            segwit_block(false, vec![]).check_basic(),
            Err("unexpected-witness")
        );
        assert_eq!(
            segwit_block(true, vec![]).check_basic(),
            Err("bad-witness-nonce-size")
        );
        // Valeur réservée différente de celle de l'engagement : racine incohérente.
        assert_eq!(
            segwit_block(true, vec![vec![9; 32]]).check_basic(),
            Err("bad-witness-merkle-match")
        );
        // Témoin modifié après coup (malléabilité) : l'engagement ne correspond plus.
        let mut b = segwit_block(true, vec![vec![0; 32]]);
        b.txs[1].witnesses[0][0][5] ^= 1;
        assert_eq!(b.check_basic(), Err("bad-witness-merkle-match"));
    }
}
