//! Bloc genesis : construction reproductible et outil de minage.

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::params::{self, ChainParams};
use crate::tx::{OutPoint, Transaction, TxIn, TxOut};

/// Coinbase du genesis, à la manière de Bitcoin : `push(486604799) push(4) push(message)`,
/// une sortie de 50 pièces vers `OP_RETURN`, donc jamais dépensable (aucun pré-minage).
pub fn genesis_coinbase(message: &str) -> Transaction {
    let msg = message.as_bytes();
    let mut script_sig = vec![0x04, 0xff, 0xff, 0x00, 0x1d, 0x01, 0x04];
    match msg.len() {
        0..=75 => script_sig.push(msg.len() as u8),
        76..=255 => script_sig.extend([0x4c, msg.len() as u8]),
        _ => panic!("message du genesis trop long (255 octets au plus)"),
    }
    script_sig.extend_from_slice(msg);
    Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint {
                txid: [0; 32],
                vout: 0xffff_ffff,
            },
            script_sig,
            sequence: 0xffff_ffff,
        }],
        outputs: vec![TxOut {
            value: 50 * params::COIN,
            script_pubkey: vec![0x6a],
        }],
        witnesses: vec![],
        lock_time: 0,
    }
}

/// En-tête du genesis pour `time` et `message` (nonce à 0).
pub fn genesis_header(p: &ChainParams, time: u32, message: &str) -> BlockHeader {
    BlockHeader {
        version: params::VERSION_TOP_BITS as i32,
        prev_block: [0; 32],
        merkle_root: genesis_coinbase(message).txid(),
        time,
        bits: p.genesis_bits,
        nonce: 0,
    }
}

/// Le genesis publié dans les paramètres du réseau.
pub fn genesis_block(p: &ChainParams) -> Block {
    let mut header = genesis_header(p, p.genesis_time, p.genesis_message);
    header.nonce = p.genesis_nonce;
    Block {
        header,
        txs: vec![genesis_coinbase(p.genesis_message)],
    }
}

/// Cherche un nonce valide pour `genesis_bits` (CPU, tous les nonces de 0 à 2^32 - 1).
pub fn mine_genesis(p: &ChainParams, time: u32, message: &str) -> (u32, Hash256) {
    let mut h = genesis_header(p, time, message);
    loop {
        if h.check_pow() {
            return (h.nonce, h.hash());
        }
        h.nonce = h
            .nonce
            .checked_add(1)
            .expect("aucun nonce valide : changer l'heure du genesis");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::{internal_to_hex, BlockHeader};
    use crate::params::{params_for, Network};

    #[test]
    fn regtest_genesis_matches_params() {
        let p = params_for(Network::Regtest);
        let g = genesis_block(p);
        assert_eq!(internal_to_hex(&g.header.hash()), p.genesis_hash);
        assert_eq!(
            internal_to_hex(&g.header.merkle_root),
            p.genesis_merkle_root
        );
        assert_eq!(g.header, BlockHeader::genesis());
        assert!(g.header.check_pow());
        assert_eq!(g.check_basic(), Ok(()));
    }

    #[test]
    fn genesis_output_is_unspendable() {
        let g = genesis_block(params_for(Network::Regtest));
        assert_eq!(g.txs.len(), 1);
        assert_eq!(g.txs[0].outputs.len(), 1);
        assert_eq!(g.txs[0].outputs[0].script_pubkey[0], 0x6a);
        assert_eq!(g.txs[0].outputs[0].value, 50 * crate::params::COIN);
    }

    #[test]
    fn genesis_message_is_in_coinbase() {
        let msg = "Le Monde 22/12/2026 un titre d'actualité assez long pour dépasser 75 octets";
        let tx = genesis_coinbase(msg);
        let sig = &tx.inputs[0].script_sig;
        assert!(sig.windows(msg.len()).any(|w| w == msg.as_bytes()));
        assert_eq!(&sig[..5], &[0x04, 0xff, 0xff, 0x00, 0x1d]);
    }

    #[test]
    fn mine_genesis_finds_regtest_nonce() {
        let p = params_for(Network::Regtest);
        let (nonce, hash) = mine_genesis(p, 1_798_000_123, "essai");
        let mut h = genesis_header(p, 1_798_000_123, "essai");
        h.nonce = nonce;
        assert_eq!(h.hash(), hash);
        assert!(h.check_pow());
    }
}
