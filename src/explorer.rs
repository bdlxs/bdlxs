//! Réponses du RPC pour l'explorateur de blocs : chaîne active seulement.

use crate::block::Block;
use crate::consensus::{algo, Algo};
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

fn algorithm(height: u32, h: &crate::header::BlockHeader) -> &'static str {
    match algo(height, h.version) {
        Some(Algo::RandomX) => "RandomX",
        _ => "SHA-256d",
    }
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
            "algorithm": algorithm(h, &b.header), "difficulty": network_difficulty(b.header.bits), "txs": b.txs.len(), "miner": miner(&b),
            "reward": crate::params::block_subsidy(h),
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
        "algorithm": algorithm(height, &b.header), "difficulty": network_difficulty(b.header.bits), "size": b.serialize(true).len(),
        "reward": crate::params::block_subsidy(height), "miner": miner(&b), "tx_count": b.txs.len(), "txs": txs,
    }))
}

/// `getnetworkstats` : hauteur, difficulté, puissance estimée et pièces créées.
pub fn network(n: &mut LocalNode) -> Result<Value, String> {
    let tip = n.utxo.height();
    let last = header_at(&mut n.headers, tip)?;
    let first = tip.saturating_sub(WINDOW);
    let (mut work, mut spacing) = (0.0, None);
    // RandomX compte à part : ses calculs ne se comparent pas à ceux de SHA-256d.
    let (mut cpu_work, mut cpu_blocks, mut cpu_bits, mut sha_bits) = (0.0, 0, None, last.bits);
    if first < tip {
        for h in first + 1..=tip {
            let header = header_at(&mut n.headers, h)?;
            let hashes = network_difficulty(header.bits) * 4_294_967_296.0;
            if algo(h, header.version) == Some(Algo::RandomX) {
                cpu_work += hashes;
                cpu_blocks += 1;
                cpu_bits = Some(header.bits);
            } else {
                work += hashes;
                sha_bits = header.bits;
            }
        }
        let took = last
            .time
            .saturating_sub(header_at(&mut n.headers, first)?.time)
            .max(1);
        work /= took as f64;
        cpu_work /= took as f64;
        spacing = Some(took as f64 / (tip - first) as f64);
    }
    let mut out = json!({
        "chain": crate::params::chain().network.name(),
        "height": tip, "hash": internal_to_hex(&last.hash()), "time": last.time,
        "difficulty": network_difficulty(sha_bits), "hashrate": work, "spacing": spacing,
        "reward": crate::params::block_subsidy(tip + 1), "supply": n.utxo.total().map_err(|e| e.to_string())?.1,
        "maturity": crate::params::coinbase_maturity(tip + 1),
        "block_time": crate::params::pace(tip + 1).spacing,
        "waiting_txs": n.mempool.len(),
        "final_height": n.tree.active_final_height(),
        "undone": n.undone.filter(|(_, t)| crate::consensus::now().saturating_sub(*t) < UNDONE_FOR)
            .map(|(blocks, time)| json!({ "blocks": blocks, "time": time })),
    });
    if crate::params::cpu().is_some_and(|(h, _)| tip + 1 >= h) {
        // Difficulté en calculs par bloc, et blocs trouvés parmi les derniers
        out["randomx"] = json!({
            "difficulty": cpu_bits.map(|b| (network_difficulty(b) * 4_294_967_296.0).round()),
            "hashrate": cpu_work, "blocks": cpu_blocks, "window": tip - first,
        });
    }
    Ok(out)
}

/// `getsupply` : pièces qui existent vraiment, lues dans l'ensemble des pièces non dépensées. Une
/// récompense non réclamée ou une pièce détruite n'y est pas ; `scheduled` est ce que les règles
/// permettaient de créer jusqu'ici, `max` ce qu'elles permettront en tout.
pub fn supply(n: &mut LocalNode) -> Result<Value, String> {
    let tip = n.utxo.height();
    let last = header_at(&mut n.headers, tip)?;
    let (utxos, total) = n.utxo.total().map_err(|e| e.to_string())?;
    Ok(json!({
        "height": tip, "hash": internal_to_hex(&last.hash()), "time": last.time,
        "utxos": utxos, "total": total,
        "scheduled": crate::params::supply(tip), "max": crate::params::supply(u32::MAX),
    }))
}

/// Retourne un bloc actif complet avec ses témoins SegWit.
pub fn raw_block(n: &mut LocalNode, params: &Value) -> Result<Value, String> {
    let h = params[0].as_u64().ok_or("hauteur invalide")?;

    let height = u32::try_from(h).map_err(|_| "hauteur invalide")?;

    let block = block_at(n, height)?;

    Ok(json!(crate::mining::to_hex(&block.serialize(true))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate::{add_block, testutil::*};
    use crate::params::COIN;
    use crate::tx::TxOut;

    #[test]
    fn supply_counts_only_the_coins_that_exist() {
        let dir = temp_dir("supply");
        let mut n = crate::node::open_node(&dir).unwrap();
        assert_eq!(supply(&mut n).unwrap()["total"], 0); // la pièce du genesis est perdue
        let tip = *grow(&mut n, g(), 3, 1).last().unwrap();
        assert_eq!(supply(&mut n).unwrap()["total"], 150 * COIN);
        // Un mineur réclame 40 BXL sur 50, et en détruit 15.
        let mut b = block_on(&n, &tip, vec![], 1);
        b.txs[0].outputs[0].value = 25 * COIN;
        b.txs[0].outputs.push(TxOut {
            value: 15 * COIN,
            script_pubkey: vec![0x6a],
        });
        b.header.merkle_root = b.compute_merkle_root().0;
        while !b.header.check_pow() {
            b.header.nonce += 1;
        }
        let hash = b.header.hash();
        add_block(&mut n, b).unwrap();
        let s = supply(&mut n).unwrap();
        assert_eq!(s["height"], 4);
        assert_eq!(s["hash"], internal_to_hex(&hash));
        assert_eq!(s["utxos"], 4);
        assert_eq!(s["total"], 175 * COIN);
        assert_eq!(s["scheduled"], 200 * COIN);
        // Une branche plus longue l'emporte : le compte suit la chaîne.
        grow(&mut n, tip, 2, 2);
        let s = supply(&mut n).unwrap();
        assert_eq!(
            (s["height"].as_u64(), s["total"].as_i64()),
            (Some(5), Some(250 * COIN))
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
