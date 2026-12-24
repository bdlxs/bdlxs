//! Ensemble UTXO en mémoire, avec connexion / déconnexion de blocs et instantané sur disque.
//!
//! Règles appliquées à la connexion (celles de `ConnectBlock` / `CheckTxInputs` qui ne
//! dépendent pas des scripts) : formes de transaction, BIP30, entrées existantes,
//! maturité des coinbases, bornes de montants, entrées >= sorties.
//! Pas encore vérifiés : scripts et signatures, sigops, poids, récompense exacte de la
//! coinbase (seule une borne haute est contrôlée, voir `connect_block`).

use crate::block::Block;
use crate::header::{BlockHeader, Hash256};
use crate::message::{put_varint, Reader};
use crate::params;
use crate::script;
use crate::tx::{OutPoint, Transaction};
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"MNAUTX01";
const OP_RETURN: u8 = 0x6a;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coin {
    pub value: i64,
    /// Hauteur du bloc qui a créé la sortie.
    pub height: u32,
    pub coinbase: bool,
    pub script: Vec<u8>,
}

impl Coin {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.value.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.push(self.coinbase as u8);
        put_varint(out, self.script.len() as u64);
        out.extend_from_slice(&self.script);
    }

    pub fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        let value = i64::from_le_bytes(r.take(8)?.try_into().unwrap());
        let height = r.u32()?;
        let coinbase = r.u8()? != 0;
        let len = r.compact_size()? as usize;
        if len > params::MAX_SCRIPT_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "script coin trop long",
            ));
        }
        let script = r.take(len)?.to_vec();
        Ok(Coin {
            value,
            height,
            coinbase,
            script,
        })
    }
}

/// De quoi annuler un bloc : sorties créées et pièces dépensées (dans l'ordre de dépense).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockUndo {
    pub created: Vec<OutPoint>,
    pub spent: Vec<(OutPoint, Coin)>,
}

impl BlockUndo {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, self.created.len() as u64);
        for op in &self.created {
            out.extend_from_slice(&op.txid);
            out.extend_from_slice(&op.vout.to_le_bytes());
        }
        put_varint(&mut out, self.spent.len() as u64);
        for (op, coin) in &self.spent {
            out.extend_from_slice(&op.txid);
            out.extend_from_slice(&op.vout.to_le_bytes());
            coin.encode(&mut out);
        }
        out
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let mut r = Reader::new(data);
        let n_created = r.compact_size()? as usize;
        if n_created > r.remaining() / 36 + 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "undo created trop grand",
            ));
        }
        let mut created = Vec::with_capacity(n_created);
        for _ in 0..n_created {
            let txid: [u8; 32] = r.take(32)?.try_into().unwrap();
            let vout = r.u32()?;
            created.push(OutPoint { txid, vout });
        }
        let n_spent = r.compact_size()? as usize;
        if n_spent > r.remaining() / 36 + 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "undo spent trop grand",
            ));
        }
        let mut spent = Vec::with_capacity(n_spent);
        for _ in 0..n_spent {
            let txid: [u8; 32] = r.take(32)?.try_into().unwrap();
            let vout = r.u32()?;
            let coin = Coin::decode(&mut r)?;
            spent.push((OutPoint { txid, vout }, coin));
        }
        if r.remaining() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "octets en trop dans undo",
            ));
        }
        Ok(BlockUndo { created, spent })
    }
}

/// Abstraction de stockage UTXO partagée entre `UtxoSet` (mémoire) et `UtxoDb` (`redb`).
pub trait CoinMap {
    fn contains_coin(&mut self, op: &OutPoint) -> Result<bool, ConnectError>;
    fn get_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError>;
    fn insert_coin(&mut self, op: OutPoint, coin: Coin);
    fn remove_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError>;
}

impl CoinMap for HashMap<OutPoint, Coin> {
    fn contains_coin(&mut self, op: &OutPoint) -> Result<bool, ConnectError> {
        Ok(self.contains_key(op))
    }

    fn get_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        Ok(self.get(op).cloned())
    }

    fn insert_coin(&mut self, op: OutPoint, coin: Coin) {
        self.insert(op, coin);
    }

    fn remove_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        Ok(self.remove(op))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub reason: &'static str,
    /// Index de la transaction fautive dans le bloc, si applicable.
    pub tx_index: Option<usize>,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.tx_index {
            Some(i) => write!(f, "{} (transaction {i})", self.reason),
            None => write!(f, "{}", self.reason),
        }
    }
}

fn err<T>(reason: &'static str, tx_index: usize) -> Result<T, ConnectError> {
    Err(ConnectError {
        reason,
        tx_index: Some(tx_index),
    })
}

fn money_range(v: i64) -> bool {
    (0..=params::MAX_MONEY).contains(&v)
}

/// Sortie jamais dépensable : non ajoutée à l'ensemble (`CScript::IsUnspendable`).
fn is_unspendable(script: &[u8]) -> bool {
    script.first() == Some(&OP_RETURN) || script.len() > params::MAX_SCRIPT_SIZE
}

/// `CheckTransaction` : contrôles sans contexte.
pub fn check_transaction(tx: &Transaction) -> Result<(), &'static str> {
    check_tx(tx, tx.is_coinbase())
}

fn check_tx(tx: &Transaction, is_coinbase: bool) -> Result<(), &'static str> {
    if tx.inputs.is_empty() {
        return Err("bad-txns-vin-empty");
    }
    if tx.outputs.is_empty() {
        return Err("bad-txns-vout-empty");
    }
    let mut total: i64 = 0;
    for o in &tx.outputs {
        if o.value < 0 {
            return Err("bad-txns-vout-negative");
        }
        if o.value > params::MAX_MONEY {
            return Err("bad-txns-vout-toolarge");
        }
        total += o.value; // borné : au plus quelques milliers de sorties <= MAX_MONEY
        if !money_range(total) {
            return Err("bad-txns-txouttotal-toolarge");
        }
    }
    let mut seen = std::collections::HashSet::with_capacity(tx.inputs.len());
    for i in &tx.inputs {
        if !seen.insert(&i.prevout) {
            return Err("bad-txns-inputs-duplicate");
        }
    }
    if is_coinbase {
        let n = tx.inputs[0].script_sig.len();
        if !(2..=100).contains(&n) {
            return Err("bad-cb-length");
        }
    } else if tx
        .inputs
        .iter()
        .any(|i| i.prevout.txid == [0u8; 32] && i.prevout.vout == 0xffff_ffff)
    {
        return Err("bad-txns-prevout-null");
    }
    Ok(())
}

pub struct UtxoSet {
    map: HashMap<OutPoint, Coin>,
    height: u32,
    tip: Hash256,
    /// Les scripts ne sont vérifiés qu'au-dessus de cette hauteur.
    verify_from: u32,
}

impl Default for UtxoSet {
    fn default() -> Self {
        Self::new()
    }
}

impl UtxoSet {
    /// Ensemble vide à la hauteur 0. Les sorties du genesis ne sont pas dépensables.
    pub fn new() -> Self {
        UtxoSet {
            map: HashMap::new(),
            height: 0,
            tip: BlockHeader::genesis().hash(),
            verify_from: 0,
        }
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Change la hauteur au-dessus de laquelle les scripts sont vérifiés (0 = toujours).
    pub fn set_verify_from(&mut self, h: u32) {
        self.verify_from = h;
    }

    pub fn tip(&self) -> Hash256 {
        self.tip
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, op: &OutPoint) -> Option<&Coin> {
        self.map.get(op)
    }

    pub fn total_value(&self) -> i64 {
        self.map.values().map(|c| c.value).sum()
    }

    /// Connecte `block` à la hauteur `height` (doit être `self.height() + 1`, et le bloc doit
    /// s'appuyer sur la pointe courante). Le bloc doit déjà avoir passé `Block::check_basic`.
    /// En cas d'erreur, l'ensemble est remis exactement dans son état d'avant.
    pub fn connect_block(&mut self, block: &Block, height: u32) -> Result<BlockUndo, ConnectError> {
        connect_block_on(
            &mut self.map,
            &mut self.height,
            &mut self.tip,
            self.verify_from,
            block,
            height,
        )
    }

    /// Déconnecte `block` (la pointe courante) à l'aide de son `undo`.
    pub fn disconnect_block(
        &mut self,
        block: &Block,
        undo: &BlockUndo,
    ) -> Result<(), ConnectError> {
        disconnect_block_on(&mut self.map, &mut self.height, &mut self.tip, block, undo)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        {
            let mut w = BufWriter::new(File::create(&tmp)?);
            w.write_all(MAGIC)?;
            w.write_all(&self.height.to_le_bytes())?;
            w.write_all(&self.tip)?;
            w.write_all(&(self.map.len() as u64).to_le_bytes())?;
            for (op, c) in &self.map {
                w.write_all(&op.txid)?;
                w.write_all(&op.vout.to_le_bytes())?;
                w.write_all(&c.value.to_le_bytes())?;
                w.write_all(&c.height.to_le_bytes())?;
                w.write_all(&[c.coinbase as u8])?;
                w.write_all(&(c.script.len() as u32).to_le_bytes())?;
                w.write_all(&c.script)?;
            }
            w.flush()?;
            w.get_ref().sync_data()?;
        }
        fs::rename(&tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<UtxoSet> {
        fn bad(m: &str) -> io::Error {
            io::Error::new(io::ErrorKind::InvalidData, m.to_string())
        }
        let mut r = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(bad("instantané UTXO invalide"));
        }
        let mut b4 = [0u8; 4];
        let mut b8 = [0u8; 8];
        r.read_exact(&mut b4)?;
        let height = u32::from_le_bytes(b4);
        let mut tip = [0u8; 32];
        r.read_exact(&mut tip)?;
        r.read_exact(&mut b8)?;
        let count = u64::from_le_bytes(b8) as usize;
        let mut map = HashMap::with_capacity(count.min(50_000_000));
        for _ in 0..count {
            let mut txid = [0u8; 32];
            r.read_exact(&mut txid)?;
            r.read_exact(&mut b4)?;
            let vout = u32::from_le_bytes(b4);
            r.read_exact(&mut b8)?;
            let value = i64::from_le_bytes(b8);
            r.read_exact(&mut b4)?;
            let h = u32::from_le_bytes(b4);
            let mut flag = [0u8; 1];
            r.read_exact(&mut flag)?;
            r.read_exact(&mut b4)?;
            let len = u32::from_le_bytes(b4) as usize;
            if len > params::MAX_SCRIPT_SIZE {
                return Err(bad("script trop long dans l'instantané"));
            }
            let mut script = vec![0u8; len];
            r.read_exact(&mut script)?;
            map.insert(
                OutPoint { txid, vout },
                Coin {
                    value,
                    height: h,
                    coinbase: flag[0] != 0,
                    script,
                },
            );
        }
        let mut extra = [0u8; 1];
        if r.read(&mut extra)? != 0 {
            return Err(bad("octets en trop dans l'instantané"));
        }
        Ok(UtxoSet {
            map,
            height,
            tip,
            verify_from: 0,
        })
    }
}

/// Connecte `block` à la hauteur `height` sur n'importe quel stockage `CoinMap`.
pub fn connect_block_on<M: CoinMap>(
    map: &mut M,
    cur_height: &mut u32,
    cur_tip: &mut Hash256,
    verify_from: u32,
    block: &Block,
    height: u32,
) -> Result<BlockUndo, ConnectError> {
    connect_block_with_mtp(map, cur_height, cur_tip, verify_from, block, height, None)
}

/// Connecte `block` avec fournisseur de Median-Time-Past (`mtp(h)` = MTP du bloc `h`).
pub fn connect_block_with_mtp<M: CoinMap>(
    map: &mut M,
    cur_height: &mut u32,
    cur_tip: &mut Hash256,
    verify_from: u32,
    block: &Block,
    height: u32,
    mtp: Option<&mut dyn FnMut(u32) -> u32>,
) -> Result<BlockUndo, ConnectError> {
    if height != *cur_height + 1 || block.header.prev_block != *cur_tip {
        return Err(ConnectError {
            reason: "block-does-not-extend-tip",
            tx_index: None,
        });
    }
    let mut undo = BlockUndo::default();
    match apply_on(map, verify_from, block, height, mtp, &mut undo) {
        Ok(()) => {
            *cur_height = height;
            *cur_tip = block.header.hash();
            Ok(undo)
        }
        Err(e) => {
            revert_on(map, &undo);
            Err(e)
        }
    }
}

fn check_bip68(
    tx: &Transaction,
    coins_meta: &[(u32, u32)], // (coin_height, coin_prev_mtp)
    block_height: u32,
    block_prev_mtp: u32,
) -> bool {
    if (tx.version as u32) < 2 {
        return true;
    }
    for (inp, &(coin_height, coin_prev_mtp)) in tx.inputs.iter().zip(coins_meta) {
        if inp.sequence & params::SEQUENCE_LOCKTIME_DISABLE_FLAG != 0 {
            continue;
        }
        let masked = inp.sequence & params::SEQUENCE_LOCKTIME_MASK;
        if inp.sequence & params::SEQUENCE_LOCKTIME_TYPE_FLAG != 0 {
            let min_time = coin_prev_mtp + (masked << params::SEQUENCE_LOCKTIME_GRANULARITY);
            if block_prev_mtp < min_time {
                return false;
            }
        } else {
            let min_height = coin_height + masked;
            if block_height < min_height {
                return false;
            }
        }
    }
    true
}

fn apply_on<M: CoinMap>(
    map: &mut M,
    verify_from: u32,
    block: &Block,
    height: u32,
    mut mtp: Option<&mut dyn FnMut(u32) -> u32>,
    undo: &mut BlockUndo,
) -> Result<(), ConnectError> {
    if block.txs.is_empty() || !block.txs[0].is_coinbase() {
        return Err(ConnectError {
            reason: "bad-cb-missing",
            tx_index: None,
        });
    }
    if block.weight() > params::MAX_BLOCK_WEIGHT {
        return Err(ConnectError {
            reason: "bad-blk-weight",
            tx_index: None,
        });
    }
    if let Err(reason) = block.check_bip34(height) {
        return err(reason, 0);
    }

    let prev_mtp = mtp
        .as_deref_mut()
        .map(|f| f(height.saturating_sub(1)))
        .unwrap_or(block.header.time);
    let mut total_sigops: i64 = 0;
    let mut fees: i64 = 0;
    for (i, tx) in block.txs.iter().enumerate() {
        let is_cb = i == 0;
        if let Err(reason) = check_tx(tx, is_cb) {
            return err(reason, i);
        }
        if !tx.is_final(height, prev_mtp) {
            return err("bad-txns-nonfinal", i);
        }
        let txid = tx.txid();

        // BIP30 : on n'écrase jamais une sortie non dépensée.
        for o in 0..tx.outputs.len() {
            if map.contains_coin(&OutPoint {
                txid,
                vout: o as u32,
            })? {
                return err("bad-txns-BIP30", i);
            }
        }

        if !is_cb {
            let mut value_in: i64 = 0;
            let mut prevs: Vec<(Vec<u8>, i64)> = Vec::with_capacity(tx.inputs.len());
            let mut lock_meta: Vec<(u32, u32)> = Vec::with_capacity(tx.inputs.len());
            for input in &tx.inputs {
                let coin = match map.remove_coin(&input.prevout)? {
                    Some(c) => c,
                    None => return err("bad-txns-inputs-missingorspent", i),
                };
                let spent_coin = coin.clone();
                let coin_prev_mtp = mtp
                    .as_deref_mut()
                    .map(|f| f(spent_coin.height.saturating_sub(1)))
                    .unwrap_or(0);
                lock_meta.push((spent_coin.height, coin_prev_mtp));
                prevs.push((coin.script.clone(), coin.value));
                undo.spent.push((input.prevout.clone(), coin));
                if spent_coin.coinbase
                    && height - spent_coin.height < params::coinbase_maturity(height)
                {
                    return err("bad-txns-premature-spend-of-coinbase", i);
                }
                if !money_range(spent_coin.value) {
                    return err("bad-txns-inputvalues-outofrange", i);
                }
                value_in += spent_coin.value;
                if !money_range(value_in) {
                    return err("bad-txns-inputvalues-outofrange", i);
                }
            }
            if height > verify_from && !check_bip68(tx, &lock_meta, height, prev_mtp) {
                return err("bad-txns-nonfinal-bip68", i);
            }
            let value_out: i64 = tx.outputs.iter().map(|o| o.value).sum();
            if value_in < value_out {
                return err("bad-txns-in-belowout", i);
            }
            let fee = value_in - value_out;
            if !money_range(fee) {
                return err("bad-txns-fee-outofrange", i);
            }
            fees += fee;
            if !money_range(fees) {
                return err("bad-txns-accumulated-fee-outofrange", i);
            }
            total_sigops += script::tx_sigop_cost(
                tx,
                |op| {
                    tx.inputs
                        .iter()
                        .position(|inp| &inp.prevout == op)
                        .map(|idx| prevs[idx].0.as_slice())
                },
                true,
                true,
            );
            if total_sigops > params::MAX_BLOCK_SIGOPS_COST {
                return err("bad-blk-sigops", i);
            }
            if height > verify_from {
                for (n, (spk, amount)) in prevs.iter().enumerate() {
                    if script::verify_input(tx, n, spk, *amount, script::CONSENSUS_FLAGS).is_err() {
                        return err("mandatory-script-verify-flag-failed", i);
                    }
                }
            }
        } else {
            total_sigops += script::tx_sigop_cost(tx, |_| None, false, false);
            if total_sigops > params::MAX_BLOCK_SIGOPS_COST {
                return err("bad-blk-sigops", i);
            }
        }

        for (o, out) in tx.outputs.iter().enumerate() {
            if is_unspendable(&out.script_pubkey) {
                continue;
            }
            let op = OutPoint {
                txid,
                vout: o as u32,
            };
            undo.created.push(op.clone());
            map.insert_coin(
                op,
                Coin {
                    value: out.value,
                    height,
                    coinbase: is_cb,
                    script: out.script_pubkey.clone(),
                },
            );
        }
    }

    // La coinbase ne peut pas dépasser subvention + frais : aucune création hors minage.
    let cb_out: i64 = block.txs[0].outputs.iter().map(|o| o.value).sum();
    if cb_out > crate::consensus::block_reward(height, fees) {
        return err("bad-cb-amount", 0);
    }
    Ok(())
}

/// Annule les modifications décrites par `undo` : d'abord on restitue les pièces
/// dépensées (en ordre inverse), puis on retire les sorties créées.
pub fn revert_on<M: CoinMap>(map: &mut M, undo: &BlockUndo) {
    for (op, coin) in undo.spent.iter().rev() {
        map.insert_coin(op.clone(), coin.clone());
    }
    for op in &undo.created {
        let _ = map.remove_coin(op);
    }
}

/// Déconnecte `block` (la pointe courante) à l'aide de son `undo`.
pub fn disconnect_block_on<M: CoinMap>(
    map: &mut M,
    cur_height: &mut u32,
    cur_tip: &mut Hash256,
    block: &Block,
    undo: &BlockUndo,
) -> Result<(), ConnectError> {
    if block.header.hash() != *cur_tip || *cur_height == 0 {
        return Err(ConnectError {
            reason: "block-is-not-tip",
            tx_index: None,
        });
    }
    revert_on(map, undo);
    *cur_height -= 1;
    *cur_tip = block.header.prev_block;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx::{TxIn, TxOut};

    const NULL: [u8; 32] = [0u8; 32];

    fn coinbase(height: u32, value: i64) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: NULL,
                    vout: 0xffff_ffff,
                },
                script_sig: [crate::block::encode_bip34_height(height), vec![0x00]].concat(), // BIP34 + bourrage (>= 2 octets)
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: vec![0x51],
            }],
            witnesses: vec![],
            lock_time: 0,
        }
    }

    fn spend(from: &Transaction, vout: u32, outs: Vec<i64>) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: from.txid(),
                    vout,
                },
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: outs
                .into_iter()
                .map(|v| TxOut {
                    value: v,
                    script_pubkey: vec![0x51],
                })
                .collect(),
            witnesses: vec![],
            lock_time: 0,
        }
    }

    fn block_on(set: &UtxoSet, txs: Vec<Transaction>) -> Block {
        let header = BlockHeader {
            version: 1,
            prev_block: set.tip(),
            merkle_root: NULL,
            time: 0,
            bits: 0,
            nonce: set.height(), // unicité du hash pour chaque hauteur
        };
        Block { header, txs }
    }

    /// Connecte `n` blocs ne contenant qu'une coinbase ; renvoie les coinbases.
    fn mine_empty(set: &mut UtxoSet, n: u32) -> Vec<Transaction> {
        let mut cbs = Vec::new();
        for _ in 0..n {
            let h = set.height() + 1;
            let cb = coinbase(h, params::block_subsidy(h));
            let b = block_on(set, vec![cb.clone()]);
            set.connect_block(&b, h).unwrap();
            cbs.push(cb);
        }
        cbs
    }

    #[test]
    fn coinbase_matures_after_100_blocks() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 100); // hauteurs 1..=100
                                             // Le bloc 101 dépense la coinbase du bloc 1 : 101 - 1 = 100, mature.
        let h = set.height() + 1;
        let sp = spend(&cbs[0], 0, vec![1_000]);
        let b = block_on(&set, vec![coinbase(h, 0), sp]);
        set.connect_block(&b, h).unwrap();
        // La coinbase du bloc 2 est mature au bloc 102, pas avant.
        let h = set.height() + 1; // 102
        let sp = spend(&cbs[1], 0, vec![1_000]);
        assert_eq!(h - 2, 100);
        let b = block_on(&set, vec![coinbase(h, 0), sp]);
        assert!(set.connect_block(&b, h).is_ok());
    }

    #[test]
    fn slow_pace_shortens_the_wait_from_its_first_block() {
        params::TEST_ASERT_HEIGHT.with(|c| c.set(Some(5)));
        params::TEST_SLOW_HEIGHT.with(|c| c.set(Some(20)));
        // Récompense du bloc `from` dépensée dans le bloc `at`.
        let spent = |from: usize, at: u32| {
            let mut set = UtxoSet::new();
            let cbs = mine_empty(&mut set, at - 1);
            let sp = spend(&cbs[from - 1], 0, vec![1_000]);
            let b = block_on(&set, vec![coinbase(at, 0), sp]);
            set.connect_block(&b, at).map(|_| ()).map_err(|e| e.reason)
        };
        let early = Err("bad-txns-premature-spend-of-coinbase");
        assert_eq!(spent(1, 19), early); // encore 100 blocs
        assert_eq!(spent(10, 20), Ok(()));
        assert_eq!(spent(11, 20), early);
        assert_eq!(spent(20, 30), Ok(()));
        assert_eq!(spent(21, 30), early);
    }

    #[test]
    fn premature_coinbase_spend_is_rejected_and_state_restored() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 99); // hauteurs 1..=99
        let before = (set.len(), set.total_value(), set.height(), set.tip());
        let h = set.height() + 1; // 100 : 100 - 1 = 99 < 100
        let b = block_on(&set, vec![coinbase(h, 0), spend(&cbs[0], 0, vec![1])]);
        let e = set.connect_block(&b, h).unwrap_err();
        assert_eq!(e.reason, "bad-txns-premature-spend-of-coinbase");
        assert_eq!(e.tx_index, Some(1));
        assert_eq!(
            before,
            (set.len(), set.total_value(), set.height(), set.tip())
        );
        assert!(set
            .get(&OutPoint {
                txid: cbs[0].txid(),
                vout: 0
            })
            .is_some());
    }

    #[test]
    fn rejects_missing_input_and_overspend() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 100);
        let h = set.height() + 1;

        let ghost = coinbase(9_999, 1); // jamais créée
        let b = block_on(&set, vec![coinbase(h, 0), spend(&ghost, 0, vec![1])]);
        assert_eq!(
            set.connect_block(&b, h).unwrap_err().reason,
            "bad-txns-inputs-missingorspent"
        );

        let v = params::block_subsidy(1);
        let b = block_on(&set, vec![coinbase(h, 0), spend(&cbs[0], 0, vec![v + 1])]);
        assert_eq!(
            set.connect_block(&b, h).unwrap_err().reason,
            "bad-txns-in-belowout"
        );
    }

    #[test]
    fn rejects_double_spend_in_same_block() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 100);
        let h = set.height() + 1;
        let a = spend(&cbs[0], 0, vec![10]);
        let mut b2 = spend(&cbs[0], 0, vec![20]);
        b2.lock_time = 1; // txid différent, même entrée
        let b = block_on(&set, vec![coinbase(h, 0), a, b2]);
        assert_eq!(
            set.connect_block(&b, h).unwrap_err().reason,
            "bad-txns-inputs-missingorspent"
        );
    }

    #[test]
    fn in_block_chain_and_disconnect_roundtrip() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 100);
        let snapshot = (set.len(), set.total_value(), set.height(), set.tip());

        let h = set.height() + 1;
        let v = params::block_subsidy(1);
        let a = spend(&cbs[0], 0, vec![v / 2, v / 2 - 100]); // frais 100
        let b_tx = spend(&a, 0, vec![v / 2 - 50]); // dépense la sortie de `a` dans le même bloc
        let blk = block_on(&set, vec![coinbase(h, 100 + 50), a.clone(), b_tx.clone()]);
        let undo = set.connect_block(&blk, h).unwrap();
        assert_eq!(set.height(), h);
        assert!(set
            .get(&OutPoint {
                txid: a.txid(),
                vout: 0
            })
            .is_none()); // dépensée
        assert!(set
            .get(&OutPoint {
                txid: a.txid(),
                vout: 1
            })
            .is_some());
        assert!(set
            .get(&OutPoint {
                txid: b_tx.txid(),
                vout: 0
            })
            .is_some());

        set.disconnect_block(&blk, &undo).unwrap();
        assert_eq!(
            snapshot,
            (set.len(), set.total_value(), set.height(), set.tip())
        );
        assert!(set
            .get(&OutPoint {
                txid: cbs[0].txid(),
                vout: 0
            })
            .is_some());
    }

    #[test]
    fn coinbase_upper_bound_and_duplicate_outputs() {
        let mut set = UtxoSet::new();
        let h = 1;
        let too_much = params::block_subsidy(h) * 2;
        let b = block_on(&set, vec![coinbase(h, too_much)]);
        assert_eq!(
            set.connect_block(&b, h).unwrap_err().reason,
            "bad-cb-amount"
        );

        // Rejouer exactement la même coinbase à la hauteur suivante est refusé : BIP34 (actif
        // dès le bloc 1) l'arrête avant même BIP30.
        mine_empty(&mut set, 1);
        let again = coinbase(1, params::block_subsidy(1));
        let b = block_on(&set, vec![again]);
        assert_eq!(
            set.connect_block(&b, 2).unwrap_err().reason,
            "bad-cb-height"
        );
    }

    #[test]
    fn scripts_are_verified_above_verify_from() {
        let mut set = UtxoSet::new();
        set.set_verify_from(0);
        let mut cbs = vec![];
        for _ in 0..100 {
            let h = set.height() + 1;
            let mut cb = coinbase(h, params::block_subsidy(h));
            // sortie 1 : OP_1 (toujours dépensable) ; la coinbase du bloc 2 utilise OP_0 (jamais)
            cb.outputs[0].script_pubkey = vec![if h == 2 { 0x00 } else { 0x51 }];
            let b = block_on(&set, vec![cb.clone()]);
            set.connect_block(&b, h).unwrap();
            cbs.push(cb);
        }
        let h = set.height() + 1;
        let b = block_on(&set, vec![coinbase(h, 0), spend(&cbs[0], 0, vec![1])]);
        assert!(set.connect_block(&b, h).is_ok()); // OP_1 : vrai
        let h = set.height() + 1;
        let b = block_on(&set, vec![coinbase(h, 0), spend(&cbs[1], 0, vec![1])]);
        let e = set.connect_block(&b, h).unwrap_err();
        assert_eq!(e.reason, "mandatory-script-verify-flag-failed");
        assert_eq!(set.height(), h - 1); // état inchangé
    }

    #[test]
    fn op_return_outputs_are_not_stored() {
        let mut set = UtxoSet::new();
        let mut cb = coinbase(1, params::block_subsidy(1));
        cb.outputs.push(TxOut {
            value: 0,
            script_pubkey: vec![OP_RETURN, 0x01, 0x02],
        });
        let b = block_on(&set, vec![cb]);
        set.connect_block(&b, 1).unwrap();
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn wrong_height_or_parent_is_rejected() {
        let mut set = UtxoSet::new();
        let b = block_on(&set, vec![coinbase(1, 0)]);
        assert_eq!(
            set.connect_block(&b, 2).unwrap_err().reason,
            "block-does-not-extend-tip"
        );
        let mut b2 = b.clone();
        b2.header.prev_block = [7u8; 32];
        assert_eq!(
            set.connect_block(&b2, 1).unwrap_err().reason,
            "block-does-not-extend-tip"
        );
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut set = UtxoSet::new();
        let cbs = mine_empty(&mut set, 5);
        let dir = std::env::temp_dir().join(format!("lcc-utxo-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("utxo.dat");
        set.save(&path).unwrap();
        let loaded = UtxoSet::load(&path).unwrap();
        assert_eq!(loaded.height(), set.height());
        assert_eq!(loaded.tip(), set.tip());
        assert_eq!(loaded.len(), set.len());
        assert_eq!(loaded.total_value(), set.total_value());
        let op = OutPoint {
            txid: cbs[2].txid(),
            vout: 0,
        };
        assert_eq!(loaded.get(&op), set.get(&op));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bip34_and_nonfinal_and_bip68_and_sigops() {
        // BIP34 : hauteur encodée en tête de coinbase
        let b_bad = block_on(&UtxoSet::new(), vec![coinbase(1, 0)]);
        assert_eq!(b_bad.check_bip34(1000), Err("bad-cb-height"));
        let mut cb_ok = coinbase(1000, 0);
        cb_ok.inputs[0].script_sig = crate::block::encode_bip34_height(1000);
        let b_ok = block_on(&UtxoSet::new(), vec![cb_ok]);
        assert_eq!(b_ok.check_bip34(1000), Ok(()));

        // Transaction non finale (lock_time >= hauteur, sequence < MAX)
        let mut set = UtxoSet::new();
        set.set_verify_from(0);
        let cbs = mine_empty(&mut set, 102);
        let h = set.height() + 1;
        let mut tx = spend(&cbs[0], 0, vec![1000]);
        tx.lock_time = h + 10;
        tx.inputs[0].sequence = 0xffff_fffe;
        let b = block_on(&set, vec![coinbase(h, 0), tx]);
        assert_eq!(
            set.connect_block(&b, h).unwrap_err().reason,
            "bad-txns-nonfinal"
        );

        // BIP68 : verrou relatif en blocs (version 2, sequence = 5 blocs)
        let mut tx68 = spend(&cbs[0], 0, vec![1000]);
        tx68.version = 2;
        tx68.inputs[0].sequence = 200; // coin créé au bloc 1 -> valide à 201
        let b68 = block_on(&set, vec![coinbase(h, 0), tx68]);
        assert_eq!(
            set.connect_block(&b68, h).unwrap_err().reason,
            "bad-txns-nonfinal-bip68"
        );

        // Limite de sigops : une sortie avec > 20 000 OP_CHECKSIG dépasse 80 000 coût
        let mut tx_sig = spend(&cbs[0], 0, vec![1000]);
        tx_sig.outputs[0].script_pubkey = vec![0xac; 20_001]; // > MAX_SCRIPT_SIZE mais testons 9_999 * 3 txs
        let mut tx_s1 = spend(&cbs[0], 0, vec![1000]);
        tx_s1.outputs[0].script_pubkey = vec![0xac; 7_000];
        let mut tx_s2 = spend(&cbs[1], 0, vec![1000]);
        tx_s2.outputs[0].script_pubkey = vec![0xac; 7_000];
        let mut tx_s3 = spend(&cbs[2], 0, vec![1000]);
        tx_s3.outputs[0].script_pubkey = vec![0xac; 7_000];
        let b_sig = block_on(&set, vec![coinbase(h, 0), tx_s1, tx_s2, tx_s3]);
        assert_eq!(
            set.connect_block(&b_sig, h).unwrap_err().reason,
            "bad-blk-sigops"
        );
        let _ = tx_sig;
    }

    #[test]
    fn bip68_reads_version_unsigned() {
        // Comme Bitcoin Core : version 0xffffffff (-1 en signé) est ≥ 2, les verrous s'appliquent.
        let mut tx = Transaction {
            version: -1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [1; 32],
                    vout: 0,
                },
                script_sig: vec![],
                sequence: 10, // 10 blocs après le coin
            }],
            outputs: vec![],
            witnesses: vec![],
            lock_time: 0,
        };
        assert!(!check_bip68(&tx, &[(100, 0)], 105, 0));
        tx.version = 1;
        assert!(check_bip68(&tx, &[(100, 0)], 105, 0));
    }
}
