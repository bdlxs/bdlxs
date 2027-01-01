//! Réponses du RPC pour l'explorateur de blocs : chaîne active seulement.

use crate::block::Block;
use crate::consensus::{algo, Algo};
use crate::header::{hex_to_internal, internal_to_hex, Hash256};
use crate::mining::LocalNode;
use crate::pool::network_difficulty;
use crate::store::HeaderStore;
use crate::tx::Transaction;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

/// Blocs au plus par appel, et transactions détaillées au plus par bloc.
const MAX_BLOCKS: u64 = 50;
const MAX_TXS: usize = 100;
const MAX_OUTPUTS: usize = 100;
const MAX_INPUTS: usize = 100;
/// Blocs ajoutés au plus à l'index des transactions par demande : la réponse vient toujours vite.
const MAX_INDEXED: usize = 50_000;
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
            "previous": internal_to_hex(&b.header.prev_block),
            "pool_id": b.txs.first().and_then(|tx| tx.inputs.first())
                .and_then(|input| crate::pool_id::declared(h, &input.script_sig)),
            "work_hex": crate::mining::to_hex(&crate::headertree::block_work(b.header.bits).to_be_bytes()),
            "algorithm": algorithm(h, &b.header), "difficulty": network_difficulty(b.header.bits), "txs": b.txs.len(), "miner": miner(&b),
            "reward": crate::params::block_subsidy(h),
        }));
    }
    Ok(Value::Array(list))
}

fn outputs(t: &Transaction) -> Vec<Value> {
    let show = |o: &crate::tx::TxOut| {
        json!({ "value": o.value,
            "address": crate::address::address_from_script(&o.script_pubkey) })
    };
    t.outputs.iter().take(MAX_OUTPUTS).map(show).collect()
}

/// Où se trouve chaque transaction de la chaîne active. Fait à la première question, puis complété.
#[derive(Default)]
pub struct TxIndex {
    /// Empreinte des blocs lus, depuis le bloc 1.
    blocks: Vec<Hash256>,
    /// Début du txid (assez pour les distinguer) et hauteur ; le bloc relu fait foi.
    heights: HashMap<u64, u32>,
}

fn short(txid: &Hash256) -> u64 {
    u64::from_le_bytes(txid[..8].try_into().unwrap())
}

impl TxIndex {
    /// Suit la chaîne active. Le nœud est rendu entre deux blocs. Faux : il reste des blocs à lire.
    fn follow(&mut self, node: &Mutex<LocalNode>) -> Result<bool, String> {
        for _ in 0..MAX_INDEXED {
            let mut n = node.lock().unwrap();
            // Blocs défaits depuis la dernière fois
            let kept = self.blocks.len();
            while let Some(last) = self.blocks.last() {
                if self.blocks.len() as u32 <= n.utxo.height() && n.tree.is_active(last) {
                    break;
                }
                self.blocks.pop();
            }
            if self.blocks.len() < kept {
                let top = self.blocks.len() as u32;
                self.heights.retain(|_, h| *h <= top);
            }
            let next = self.blocks.len() as u32 + 1;
            if next > n.utxo.height() {
                return Ok(true);
            }
            let b = block_at(&mut n, next)?;
            drop(n);
            for t in &b.txs {
                self.heights.insert(short(&t.txid()), next);
            }
            self.blocks.push(b.header.hash());
        }
        Ok(false)
    }
}

/// `gettransaction TXID` : confirmée dans la chaîne active, ou en attente.
pub fn transaction(
    node: &Mutex<LocalNode>,
    index: &Mutex<TxIndex>,
    params: &Value,
) -> Result<Value, String> {
    let wanted = params[0].as_str().unwrap_or_default();
    if wanted.len() != 64 || !wanted.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("txid attendu".into());
    }
    let txid = hex_to_internal(wanted);
    let mut index = index.lock().unwrap();
    let complete = index.follow(node)?;
    let height = index.heights.get(&short(&txid)).copied();
    drop(index);
    let mut n = node.lock().unwrap();
    if let Some(height) = height.filter(|h| *h <= n.utxo.height()) {
        let b = block_at(&mut n, height)?;
        if let Some(t) = b.txs.iter().find(|t| t.txid() == txid) {
            let mut out = describe(t);
            out["height"] = height.into();
            out["block"] = internal_to_hex(&b.header.hash()).into();
            out["time"] = b.header.time.into();
            out["confirmations"] = (n.utxo.height() - height + 1).into();
            out["final"] = (n.tree.is_final(height) == Some(true)).into();
            return Ok(out);
        }
    }
    if let Some(e) = n.mempool.get(&txid) {
        let mut out = describe(&e.tx);
        out["confirmations"] = 0.into();
        return Ok(out);
    }
    Err(match complete {
        true => "transaction inconnue".into(),
        false => "transactions en cours de lecture, réessayez".into(),
    })
}

fn describe(t: &Transaction) -> Value {
    let from = t.inputs.iter().filter(|_| !t.is_coinbase());
    let from = from
        .take(MAX_INPUTS)
        .map(|i| json!({ "txid": internal_to_hex(&i.prevout.txid), "vout": i.prevout.vout }));
    json!({ "txid": internal_to_hex(&t.txid()), "coinbase": t.is_coinbase(),
        "size": t.serialize(true).len(), "inputs": from.collect::<Vec<_>>(),
        "input_count": if t.is_coinbase() { 0 } else { t.inputs.len() },
        "outputs": outputs(t), "output_count": t.outputs.len() })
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
            json!({ "txid": internal_to_hex(&t.txid()), "coinbase": t.is_coinbase(),
                "outputs": outputs(t), "output_count": t.outputs.len() })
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
    fn transactions_are_found_and_follow_the_chain() {
        let dir = temp_dir("txindex");
        let mut n = crate::node::open_node(&dir).unwrap();
        let first = *grow(&mut n, g(), 1, 1).last().unwrap();
        grow(&mut n, first, 2, 1);
        let node = Mutex::new(n);
        let index = Mutex::default();
        let ask = |txid: &str| transaction(&node, &index, &json!([txid]));
        let coinbase = |h: u32| {
            let b = block_at(&mut node.lock().unwrap(), h).unwrap();
            internal_to_hex(&b.txs[0].txid())
        };
        let (low, high) = (coinbase(1), coinbase(3));
        let t = ask(&low).unwrap();
        assert_eq!((&t["height"], &t["confirmations"]), (&json!(1), &json!(3)));
        assert_eq!(
            (&t["coinbase"], &t["input_count"]),
            (&json!(true), &json!(0))
        );
        assert_eq!(t["txid"], json!(low));
        assert_eq!(t["outputs"][0]["value"], 50 * COIN);
        assert_eq!(ask(&high).unwrap()["height"], 3);
        // Une branche plus longue défait les blocs 2 et 3.
        grow(&mut node.lock().unwrap(), first, 3, 2);
        assert!(ask(&high).is_err());
        assert_eq!(ask(&low).unwrap()["confirmations"], 4);
        assert_eq!(ask(&coinbase(4)).unwrap()["height"], 4);
        assert_eq!(index.lock().unwrap().heights.len(), 4);
        for bad in ["", "12", &"z".repeat(64), &"0".repeat(64)] {
            assert!(ask(bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(dir).ok();
    }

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
