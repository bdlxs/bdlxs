//! Téléchargement de blocs complets (`getdata`) et vérification contre les en-têtes connus.

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::message::{put_varint, Reader};
use crate::peer::Peer;

/// Type d'inventaire « bloc avec témoins » (MSG_BLOCK | MSG_WITNESS_FLAG).
pub const MSG_WITNESS_BLOCK: u32 = 0x4000_0002;
/// Taille d'un lot : reste très en dessous de MAX_PAYLOAD par message.
const BATCH: usize = 8;

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Demande les blocs `hashes` (ordre interne) et les renvoie dans le même ordre.
/// Chaque bloc reçu doit correspondre à un hash demandé ; un `notfound` est une erreur.
pub fn fetch_blocks(peer: &mut Peer, hashes: &[Hash256]) -> Result<Vec<Block>, String> {
    Ok(fetch_blocks_raw(peer, hashes, BATCH)?
        .into_iter()
        .map(|(b, _)| b)
        .collect())
}

/// Comme `fetch_blocks`, avec la taille de lot au choix et les octets bruts de chaque bloc
/// (ce sont eux qu'on range sur disque).
pub fn fetch_blocks_raw(
    peer: &mut Peer,
    hashes: &[Hash256],
    batch: usize,
) -> Result<Vec<(Block, Vec<u8>)>, String> {
    let mut out = Vec::with_capacity(hashes.len());
    for chunk in hashes.chunks(batch.max(1)) {
        let mut p = Vec::new();
        put_varint(&mut p, chunk.len() as u64);
        for h in chunk {
            p.extend_from_slice(&MSG_WITNESS_BLOCK.to_le_bytes());
            p.extend_from_slice(h);
        }
        peer.send("getdata", &p).map_err(s)?;

        let mut got: Vec<Option<(Block, Vec<u8>)>> = vec![None; chunk.len()];
        let mut remaining = chunk.len();
        while remaining > 0 {
            let (cmd, payload) = peer.recv().map_err(s)?;
            match cmd.as_str() {
                "block" => {
                    let block = Block::parse(&payload).map_err(s)?;
                    let hash = block.header.hash();
                    let i = chunk
                        .iter()
                        .position(|x| *x == hash)
                        .ok_or("bloc reçu qui n'a pas été demandé")?;
                    if got[i].replace((block, payload)).is_none() {
                        remaining -= 1;
                    }
                }
                "notfound" => {
                    let mut r = Reader::new(&payload);
                    let n = r.varint().map_err(s)?;
                    return Err(format!("le pair ne connaît pas {n} des blocs demandés"));
                }
                "ping" => peer.send("pong", &payload).map_err(s)?,
                _ => {}
            }
        }
        out.extend(got.into_iter().map(|b| b.expect("compteur cohérent")));
    }
    Ok(out)
}

/// Résumé d'un bloc vérifié, pour l'affichage.
pub struct BlockReport {
    pub tx_count: usize,
    pub segwit_txs: usize,
    pub size: usize,
}

/// Contrôles : l'en-tête du bloc est exactement celui déjà validé, la forme est bonne
/// et la merkle root recalculée sur les txid égale celle de l'en-tête.
pub fn verify_block(block: &Block, expected: &BlockHeader) -> Result<BlockReport, String> {
    if block.header != *expected {
        return Err("l'en-tête du bloc diffère de celui de la chaîne".into());
    }
    block.check_basic().map_err(|e| e.to_string())?;
    let raw = block.serialize(true);
    Ok(BlockReport {
        tx_count: block.txs.len(),
        segwit_txs: block.txs.iter().filter(|t| t.has_witness()).count(),
        size: raw.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_foreign_header() {
        let g = BlockHeader::genesis();
        let mut other = g;
        other.nonce ^= 1;
        let mut b = g.serialize().to_vec();
        b.push(0);
        // bloc sans transaction : doit échouer sur l'en-tête avant tout autre contrôle
        let block = Block::parse(&b).unwrap();
        assert!(verify_block(&block, &other).is_err());
    }
}
