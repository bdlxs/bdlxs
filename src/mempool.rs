//! Mempool, politique de standardisation et sélection de transactions pour le mining.

use crate::block::Block;
use crate::header::Hash256;
use crate::params;
use crate::script::{
    self, tx_sigop_cost, CONSENSUS_FLAGS, DISCOURAGE_NOPS, LOW_S, MINIMALDATA, MINIMALIF,
    NULLDUMMY, NULLFAIL, SIGPUSHONLY, STRICTENC, WITNESS_PUBKEYTYPE,
};
use crate::tx::{OutPoint, Transaction};
use crate::utxo::{check_transaction, Coin, CoinMap};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_STANDARD_TX_WEIGHT: usize = 400_000;
pub const MAX_STANDARD_TX_SIGOPS_COST: i64 = 16_000;
pub const MAX_OP_RETURN_RELAY: usize = 83;
pub const DEFAULT_MIN_RELAY_FEE_PER_KB: i64 = 1_000;
pub const MAX_MEMPOOL_TXS: usize = 50_000;

/// Flags de script standard (consensus + politique de relais).
pub const STANDARD_SCRIPT_FLAGS: u32 = CONSENSUS_FLAGS
    | STRICTENC
    | LOW_S
    | MINIMALDATA
    | NULLDUMMY
    | SIGPUSHONLY
    | DISCOURAGE_NOPS
    | MINIMALIF
    | NULLFAIL
    | WITNESS_PUBKEYTYPE;

#[derive(Debug, Clone)]
pub struct MempoolEntry {
    pub txid: Hash256,
    pub tx: Transaction,
    pub fee: i64,
    pub weight: usize,
    pub vsize: usize,
    pub sigops_cost: i64,
    pub time_added: u64,
    pub depends: Vec<Hash256>,
}

impl MempoolEntry {
    pub fn fee_rate_sat_per_kb(&self) -> u64 {
        if self.vsize == 0 {
            return 0;
        }
        ((self.fee as u128 * 1000) / self.vsize as u128) as u64
    }
}

/// Vérifie si `script_sig` ne contient que des empilements de données.
fn is_push_only(script: &[u8]) -> bool {
    let mut pc = 0usize;
    while pc < script.len() {
        let op = script[pc];
        pc += 1;
        if op > 0x60 {
            return false;
        }
        let len = match op {
            0x01..=0x4b => op as usize,
            0x4c => {
                if pc >= script.len() {
                    return false;
                }
                let l = script[pc] as usize;
                pc += 1;
                l
            }
            0x4d => {
                if pc + 2 > script.len() {
                    return false;
                }
                let l = u16::from_le_bytes([script[pc], script[pc + 1]]) as usize;
                pc += 2;
                l
            }
            0x4e => {
                if pc + 4 > script.len() {
                    return false;
                }
                let l = u32::from_le_bytes(script[pc..pc + 4].try_into().unwrap()) as usize;
                pc += 4;
                l
            }
            _ => 0,
        };
        if pc + len > script.len() {
            return false;
        }
        pc += len;
    }
    true
}

fn is_standard_spk(spk: &[u8]) -> bool {
    // P2PKH
    if spk.len() == 25
        && spk[0] == 0x76
        && spk[1] == 0xa9
        && spk[2] == 20
        && spk[23] == 0x88
        && spk[24] == 0xac
    {
        return true;
    }
    // P2SH
    if spk.len() == 23 && spk[0] == 0xa9 && spk[1] == 20 && spk[22] == 0x87 {
        return true;
    }
    // SegWit v0 (P2WPKH = 22, P2WSH = 34)
    if spk.len() == 22 && spk[0] == 0x00 && spk[1] == 20 {
        return true;
    }
    if spk.len() == 34 && spk[0] == 0x00 && spk[1] == 32 {
        return true;
    }
    // OP_RETURN
    if !spk.is_empty()
        && spk[0] == 0x6a
        && spk.len() <= MAX_OP_RETURN_RELAY
        && is_push_only(&spk[1..])
    {
        return true;
    }
    false
}

fn dust_threshold(spk: &[u8]) -> i64 {
    if spk.first() == Some(&0x6a) {
        return 0;
    }
    let is_witness = (spk.len() == 22 || spk.len() == 34) && spk[0] == 0x00;
    let spend_size = if is_witness { 67 } else { 148 };
    let total_size = 8 + 1 + spk.len() + spend_size;
    (total_size as i64 * 3 * DEFAULT_MIN_RELAY_FEE_PER_KB) / 1000
}

/// Politique de standardisation (`IsStandardTx`).
pub fn is_standard_tx(tx: &Transaction) -> Result<(), &'static str> {
    if tx.version < 1 || tx.version > 2 {
        return Err("non-standard-version");
    }
    if tx.weight() > MAX_STANDARD_TX_WEIGHT {
        return Err("tx-size");
    }
    for inp in &tx.inputs {
        if inp.script_sig.len() > 1650 {
            return Err("scriptsig-size");
        }
        if !is_push_only(&inp.script_sig) {
            return Err("scriptsig-not-pushonly");
        }
    }
    let mut data_carriers = 0usize;
    for out in &tx.outputs {
        if !is_standard_spk(&out.script_pubkey) {
            return Err("scriptpubkey");
        }
        if out.script_pubkey.first() == Some(&0x6a) {
            data_carriers += 1;
            if data_carriers > 1 {
                return Err("multi-op-return");
            }
        } else if out.value < dust_threshold(&out.script_pubkey) {
            return Err("dust");
        }
    }
    Ok(())
}

pub struct Mempool {
    entries: HashMap<Hash256, MempoolEntry>,
    spent: HashMap<OutPoint, Hash256>,
    min_relay_fee_per_kb: i64,
}

impl Default for Mempool {
    fn default() -> Self {
        Self::new()
    }
}

impl Mempool {
    pub fn new() -> Self {
        Mempool {
            entries: HashMap::new(),
            spent: HashMap::new(),
            min_relay_fee_per_kb: DEFAULT_MIN_RELAY_FEE_PER_KB,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, txid: &Hash256) -> bool {
        self.entries.contains_key(txid)
    }

    pub fn get(&self, txid: &Hash256) -> Option<&MempoolEntry> {
        self.entries.get(txid)
    }

    pub fn txids(&self) -> Vec<Hash256> {
        self.entries.keys().copied().collect()
    }

    /// Accepte une transaction dans le mempool (`AcceptToMemoryPool`).
    pub fn accept_tx<M: CoinMap>(
        &mut self,
        tx: Transaction,
        coins: &mut M,
        chain_height: u32,
        mtp: u32,
    ) -> Result<Hash256, &'static str> {
        self.accept(tx, coins, chain_height, mtp, true)
    }

    fn accept<M: CoinMap>(
        &mut self,
        tx: Transaction,
        coins: &mut M,
        chain_height: u32,
        mtp: u32,
        check_scripts: bool,
    ) -> Result<Hash256, &'static str> {
        if self.entries.len() >= MAX_MEMPOOL_TXS {
            return Err("mempool-full");
        }
        if tx.is_coinbase() {
            return Err("coinbase");
        }
        check_transaction(&tx)?;
        is_standard_tx(&tx)?;
        if !tx.is_final(chain_height + 1, mtp) {
            return Err("non-final");
        }

        let txid = tx.txid();
        if self.entries.contains_key(&txid) {
            return Err("txn-already-in-mempool");
        }
        for inp in &tx.inputs {
            if self.spent.contains_key(&inp.prevout) {
                return Err("txn-mempool-conflict");
            }
        }

        let mut value_in: i64 = 0;
        let mut prevs: Vec<(Vec<u8>, i64)> = Vec::with_capacity(tx.inputs.len());
        let mut depends = Vec::new();
        for inp in &tx.inputs {
            let coin = if let Some(parent) = self.entries.get(&inp.prevout.txid) {
                let out = parent
                    .tx
                    .outputs
                    .get(inp.prevout.vout as usize)
                    .ok_or("missing-inputs")?;
                if !depends.contains(&parent.txid) {
                    depends.push(parent.txid);
                }
                Coin {
                    value: out.value,
                    height: chain_height + 1,
                    coinbase: false,
                    script: out.script_pubkey.clone(),
                }
            } else {
                coins
                    .get_coin(&inp.prevout)
                    .map_err(|_| "utxo-error")?
                    .ok_or("missing-inputs")?
            };

            if coin.coinbase
                && (chain_height + 1).saturating_sub(coin.height) < params::COINBASE_MATURITY
            {
                return Err("bad-txns-premature-spend-of-coinbase");
            }
            if coin.value < 0 || coin.value > params::MAX_MONEY {
                return Err("bad-txns-inputvalues-outofrange");
            }
            value_in = value_in
                .checked_add(coin.value)
                .ok_or("bad-txns-inputvalues-outofrange")?;
            if value_in > params::MAX_MONEY {
                return Err("bad-txns-inputvalues-outofrange");
            }
            prevs.push((coin.script, coin.value));
        }

        let value_out: i64 = tx.outputs.iter().map(|o| o.value).sum();
        if value_in < value_out {
            return Err("bad-txns-in-belowout");
        }
        let fee = value_in - value_out;
        let vsize = tx.vsize();
        let min_fee = ((vsize as i64) * self.min_relay_fee_per_kb + 999) / 1000;
        if fee < min_fee {
            return Err("min-relay-fee-not-met");
        }

        let sigops_cost = tx_sigop_cost(
            &tx,
            |op| {
                tx.inputs
                    .iter()
                    .position(|inp| &inp.prevout == op)
                    .map(|idx| prevs[idx].0.as_slice())
            },
            true,
            true,
        );
        if sigops_cost > MAX_STANDARD_TX_SIGOPS_COST {
            return Err("bad-txns-too-many-sigops");
        }

        for (n, (spk, amount)) in prevs.iter().enumerate() {
            if check_scripts
                && script::verify_input(&tx, n, spk, *amount, STANDARD_SCRIPT_FLAGS).is_err()
            {
                return Err("mandatory-script-verify-flag-failed");
            }
        }

        for inp in &tx.inputs {
            self.spent.insert(inp.prevout.clone(), txid);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let weight = tx.weight();
        self.entries.insert(
            txid,
            MempoolEntry {
                txid,
                tx,
                fee,
                weight,
                vsize,
                sigops_cost,
                time_added: now,
                depends,
            },
        );
        Ok(txid)
    }

    /// Remet une transaction qui sortait de ce mempool : tout est revérifié sauf ses scripts
    /// (le txid d'une entrée engage la sortie dépensée, le résultat ne peut pas changer).
    pub fn readmit<M: CoinMap>(
        &mut self,
        tx: Transaction,
        coins: &mut M,
        chain_height: u32,
        mtp: u32,
    ) -> Result<Hash256, &'static str> {
        self.accept(tx, coins, chain_height, mtp, false)
    }

    /// Vide le mempool et rend ses transactions, les parents avant leurs enfants.
    pub fn take_ordered(&mut self) -> Vec<Transaction> {
        self.spent.clear();
        let mut entries = std::mem::take(&mut self.entries);
        let mut waiting: HashMap<Hash256, usize> = HashMap::new();
        let mut children: HashMap<Hash256, Vec<Hash256>> = HashMap::new();
        let mut ready = Vec::new();
        for e in entries.values() {
            if e.depends.is_empty() {
                ready.push(e.txid);
            } else {
                waiting.insert(e.txid, e.depends.len());
                for d in &e.depends {
                    children.entry(*d).or_default().push(e.txid);
                }
            }
        }
        let mut out = Vec::with_capacity(entries.len());
        while let Some(txid) = ready.pop() {
            for c in children.remove(&txid).unwrap_or_default() {
                let left = waiting.get_mut(&c).unwrap();
                *left -= 1;
                if *left == 0 {
                    ready.push(c);
                }
            }
            out.extend(entries.remove(&txid).map(|e| e.tx));
        }
        out
    }

    /// Retire du mempool les transactions confirmées dans `block` et leurs conflits.
    pub fn remove_for_block(&mut self, block: &Block) {
        let mut to_remove: Vec<Hash256> = Vec::new();
        for tx in &block.txs {
            let txid = tx.txid();
            if self.entries.contains_key(&txid) {
                to_remove.push(txid);
            }
            for inp in &tx.inputs {
                if let Some(&conflict) = self.spent.get(&inp.prevout) {
                    if !to_remove.contains(&conflict) {
                        to_remove.push(conflict);
                    }
                }
            }
        }
        // Supprime aussi les descendants des transactions supprimées.
        let mut idx = 0;
        while idx < to_remove.len() {
            let dead = to_remove[idx];
            idx += 1;
            if let Some(entry) = self.entries.remove(&dead) {
                for inp in &entry.tx.inputs {
                    self.spent.remove(&inp.prevout);
                }
            }
            let children: Vec<Hash256> = self
                .entries
                .values()
                .filter(|e| e.depends.contains(&dead))
                .map(|e| e.txid)
                .collect();
            for c in children {
                if !to_remove.contains(&c) {
                    to_remove.push(c);
                }
            }
        }
    }

    /// Sélectionne des transactions pour un bloc en ordre topologique, triées par feerate.
    pub fn select_for_block(&self, max_weight: usize, max_sigops: i64) -> Vec<MempoolEntry> {
        let mut sorted: Vec<&MempoolEntry> = self.entries.values().collect();
        sorted.sort_by(|a, b| b.fee_rate_sat_per_kb().cmp(&a.fee_rate_sat_per_kb()));

        let mut selected = Vec::new();
        let mut included: HashSet<Hash256> = HashSet::new();
        let mut cur_weight = 0usize;
        let mut cur_sigops = 0i64;

        // Boucle simple pour respecter les dépendances parent->enfant.
        let mut progress = true;
        while progress {
            progress = false;
            for &entry in &sorted {
                if included.contains(&entry.txid) {
                    continue;
                }
                if !entry.depends.iter().all(|d| included.contains(d)) {
                    continue;
                }
                if cur_weight + entry.weight > max_weight
                    || cur_sigops + entry.sigops_cost > max_sigops
                {
                    continue;
                }
                cur_weight += entry.weight;
                cur_sigops += entry.sigops_cost;
                included.insert(entry.txid);
                selected.push(entry.clone());
                progress = true;
            }
        }
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::sha256d;
    use crate::tx::{TxIn, TxOut};
    use ripemd::Ripemd160;
    use secp256k1::{Message, Secp256k1, SecretKey};
    use sha2::{Digest, Sha256};

    fn sign_p2pkh_tx(
        sk_bytes: [u8; 32],
        prev: OutPoint,
        prev_val: i64,
        out_val: i64,
        to_h160: [u8; 20],
    ) -> (Transaction, Vec<u8>) {
        let secp = Secp256k1::new();
        let sk = SecretKey::from_slice(&sk_bytes).unwrap();
        let pk = secp256k1::PublicKey::from_secret_key(&secp, &sk);
        let pk_bytes = pk.serialize();
        let h160: [u8; 20] = Ripemd160::digest(Sha256::digest(pk_bytes)).into();

        let mut spk_prev = vec![0x76, 0xa9, 20];
        spk_prev.extend_from_slice(&h160);
        spk_prev.extend_from_slice(&[0x88, 0xac]);

        let mut spk_out = vec![0x76, 0xa9, 20];
        spk_out.extend_from_slice(&to_h160);
        spk_out.extend_from_slice(&[0x88, 0xac]);

        let mut tx = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: prev,
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: out_val,
                script_pubkey: spk_out,
            }],
            witnesses: vec![],
            lock_time: 0,
        };

        let mut preimage = Vec::new();
        // Legacy SIGHASH_ALL
        let mut copy = tx.clone();
        copy.inputs[0].script_sig = spk_prev.clone();
        preimage.extend_from_slice(&copy.serialize(false));
        preimage.extend_from_slice(&1u32.to_le_bytes());
        let digest = sha256d(&preimage);
        let msg = Message::from_slice(&digest).unwrap();
        let sig = secp.sign_ecdsa(&msg, &sk);
        let mut der = sig.serialize_der().to_vec();
        der.push(0x01); // SIGHASH_ALL

        let mut script_sig = vec![der.len() as u8];
        script_sig.extend_from_slice(&der);
        script_sig.push(pk_bytes.len() as u8);
        script_sig.extend_from_slice(&pk_bytes);
        tx.inputs[0].script_sig = script_sig;

        let _ = prev_val;
        (tx, spk_prev)
    }

    #[test]
    fn take_ordered_is_linear_and_puts_parents_first() {
        // Longue chaîne de dépendances, les enfants aux frais les plus élevés (pire cas).
        let n = 20_000u32;
        let id = |i: u32| {
            let mut h = [0u8; 32];
            h[..4].copy_from_slice(&i.to_le_bytes());
            h
        };
        let mut m = Mempool::new();
        for i in 0..n {
            let tx = Transaction {
                version: 2,
                inputs: vec![],
                outputs: vec![],
                witnesses: vec![],
                lock_time: i,
            };
            m.entries.insert(
                id(i),
                MempoolEntry {
                    txid: id(i),
                    tx,
                    fee: i as i64,
                    weight: 4,
                    vsize: 1,
                    sigops_cost: 0,
                    time_added: 0,
                    depends: if i == 0 { vec![] } else { vec![id(i - 1)] },
                },
            );
        }
        let t0 = std::time::Instant::now();
        let order: Vec<u32> = m.take_ordered().iter().map(|t| t.lock_time).collect();
        assert_eq!(order, (0..n).collect::<Vec<_>>());
        assert!(m.is_empty());
        let took = t0.elapsed();
        assert!(took < std::time::Duration::from_millis(500), "{took:?}");
    }

    #[test]
    fn mempool_accepts_chains_rejects_doublespend_and_removes_on_block() {
        let mut coins: HashMap<OutPoint, Coin> = HashMap::new();
        let op1 = OutPoint {
            txid: [1u8; 32],
            vout: 0,
        };
        let (tx1, spk1) = sign_p2pkh_tx([0x11; 32], op1.clone(), 100_000, 90_000, [0x22; 20]);
        coins.insert(
            op1.clone(),
            Coin {
                value: 100_000,
                height: 1,
                coinbase: false,
                script: spk1,
            },
        );

        let mut mp = Mempool::new();
        let txid1 = mp
            .accept_tx(tx1.clone(), &mut coins, 200, 1_600_000_000)
            .unwrap();
        assert_eq!(mp.len(), 1);

        // Double-spend rejeté
        let (tx_ds, _) = sign_p2pkh_tx([0x11; 32], op1, 100_000, 80_000, [0x33; 20]);
        assert_eq!(
            mp.accept_tx(tx_ds, &mut coins, 200, 1_600_000_000)
                .unwrap_err(),
            "txn-mempool-conflict"
        );

        // Dust rejeté
        let (tx_dust, _) = sign_p2pkh_tx(
            [0x11; 32],
            OutPoint {
                txid: [2u8; 32],
                vout: 0,
            },
            100_000,
            10,
            [0x33; 20],
        );
        assert_eq!(is_standard_tx(&tx_dust).unwrap_err(), "dust");

        // Sélection pour bloc
        let selected = mp.select_for_block(4_000_000, 80_000);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].txid, txid1);

        // Suppression à la confirmation
        let blk = Block {
            header: crate::header::BlockHeader::genesis(),
            txs: vec![tx1],
        };
        mp.remove_for_block(&blk);
        assert!(mp.is_empty());
    }
}
