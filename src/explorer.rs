//! Réponses du RPC pour l'explorateur de blocs : chaîne active seulement.

use crate::block::Block;
use crate::header::{hex_to_internal, internal_to_hex};
use crate::mining::LocalNode;
use crate::pool::network_difficulty;
use crate::store::HeaderStore;
use serde_json::{json, Value};
use std::sync::Mutex;

/// Blocs au plus par appel, et transactions détaillées au plus par bloc.
const MAX_BLOCKS: u64 = 50;
const MAX_TXS: usize = 100;
const MAX_OUTPUTS: usize = 100;
/// Blocs sur lesquels la puissance du réseau est estimée.
const WINDOW: u32 = 60;
/// Un grand retour en arrière de la chaîne est signalé pendant ce temps (secondes).
const UNDONE_FOR: u32 = 86_400;

fn block_at(n: &mut LocalNode, height: u32) -> Result<Block, String> {
    if height > n.utxo.height() {
        return Err("hauteur inconnue".into());
    }
    if height == 0 {
        return Ok(crate::genesis::genesis_block(crate::params::chain()));
    }
    let raw = n.blocks.get(height).map_err(|e| e.to_string())?;
    Block::parse(&raw.ok_or("bloc absent")?).map_err(|e| e.to_string())
}

fn miner(b: &Block) -> Option<String> {
    let out = b.txs.first()?.outputs.first()?;
    crate::address::address_from_script(&out.script_pubkey)
}

fn header_at(headers: &mut HeaderStore, h: u32) -> Result<crate::header::BlockHeader, String> {
    let found = headers.header_at(h).map_err(|e| e.to_string())?;
    found.ok_or_else(|| "en-tête absent".into())
}

/// `getblocks [HAUTEUR, NOMBRE]` : du plus récent au plus ancien.
/// Le nœud est rendu entre deux blocs : une grosse page ne retarde pas le minage.
pub fn blocks(node: &Mutex<LocalNode>, params: &Value) -> Result<Value, String> {
    let tip = node.lock().unwrap().utxo.height();
    let from = params[0].as_u64().map_or(tip, |h| h.min(tip as u64) as u32);
    let count = params[1].as_u64().unwrap_or(20).min(MAX_BLOCKS) as u32;
    let last = (from + 1).saturating_sub(count);
    let mut list = Vec::new();
    for h in (last..=from).rev() {
        let b = block_at(&mut node.lock().unwrap(), h)?;
        list.push(json!({
            "height": h, "hash": internal_to_hex(&b.header.hash()), "time": b.header.time,
            "difficulty": network_difficulty(b.header.bits), "txs": b.txs.len(), "miner": miner(&b),
        }));
    }
    Ok(Value::Array(list))
}

/// `getblock HAUTEUR|EMPREINTE`.
pub fn block(n: &mut LocalNode, params: &Value) -> Result<Value, String> {
    let wanted = params[0].as_str().ok_or("hauteur ou empreinte attendue")?;
    let height = if wanted.len() == 64 && wanted.bytes().all(|b| b.is_ascii_hexdigit()) {
        let hash = hex_to_internal(wanted);
        if !n.tree.is_active(&hash) {
            return Err("bloc inconnu".into());
        }
        n.tree.height_of(&hash).ok_or("bloc inconnu")?
    } else {
        wanted.parse().map_err(|_| "hauteur invalide")?
    };
    let b = block_at(n, height)?;
    let txs: Vec<Value> = b
        .txs
        .iter()
        .take(MAX_TXS)
        .map(|t| {
            let outputs = t.outputs.iter().take(MAX_OUTPUTS).map(|o| {
                json!({ "value": o.value,
                    "address": crate::address::address_from_script(&o.script_pubkey) })
            });
            json!({ "txid": internal_to_hex(&t.txid()), "coinbase": t.is_coinbase(),
                "outputs": outputs.collect::<Vec<_>>(), "output_count": t.outputs.len() })
        })
        .collect();
    Ok(json!({
        "height": height, "hash": internal_to_hex(&b.header.hash()),
        "previous": (height > 0).then(|| internal_to_hex(&b.header.prev_block)),
        "confirmations": n.utxo.height() - height + 1,
        "final": n.tree.is_final(height) == Some(true),
        "time": b.header.time, "bits": format!("{:08x}", b.header.bits),
        "difficulty": network_difficulty(b.header.bits), "size": b.serialize(true).len(),
        "miner": miner(&b), "tx_count": b.txs.len(), "txs": txs,
    }))
}

/// `getnetworkstats` : hauteur, difficulté, puissance estimée et pièces créées.
pub fn network(n: &mut LocalNode) -> Result<Value, String> {
    let tip = n.utxo.height();
    let last = header_at(&mut n.headers, tip)?;
    let first = tip.saturating_sub(WINDOW);
    let (mut work, mut spacing) = (0.0, None);
    if first < tip {
        for h in first + 1..=tip {
            work += network_difficulty(header_at(&mut n.headers, h)?.bits) * 4_294_967_296.0;
        }
        let took = last
            .time
            .saturating_sub(header_at(&mut n.headers, first)?.time)
            .max(1);
        work /= took as f64;
        spacing = Some(took as f64 / (tip - first) as f64);
    }
    Ok(json!({
        "chain": crate::params::chain().network.name(),
        "height": tip, "hash": internal_to_hex(&last.hash()), "time": last.time,
        "difficulty": network_difficulty(last.bits), "hashrate": work, "spacing": spacing,
        "reward": crate::params::block_subsidy(tip + 1), "supply": supply(tip),
        "waiting_txs": n.mempool.len(),
        "final_height": n.tree.final_block().map(|_| n.tree.final_height()),
        "undone": n.undone.filter(|(_, t)| crate::consensus::now().saturating_sub(*t) < UNDONE_FOR)
            .map(|(blocks, time)| json!({ "blocks": blocks, "time": time })),
    }))
}

/// Pièces créées au plus jusqu'à cette hauteur ; celles du genesis sont impossibles à dépenser.
fn supply(tip: u32) -> i64 {
    let era = crate::params::HALVING_INTERVAL;
    let whole: i64 = (0..tip / era)
        .map(|e| crate::params::block_subsidy(e * era) * era as i64)
        .sum();
    let rest = (tip % era + 1) as i64 * crate::params::block_subsidy(tip);
    whole + rest - crate::params::block_subsidy(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supply_follows_the_halvings() {
        let coin = crate::params::COIN;
        let era = crate::params::HALVING_INTERVAL;
        assert_eq!(supply(0), 0);
        assert_eq!(supply(3), 150 * coin);
        assert_eq!(supply(era), (50 * (era as i64 - 1) + 25) * coin);
    }
}
