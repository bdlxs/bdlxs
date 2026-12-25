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
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_STANDARD_TX_WEIGHT: usize = 400_000;
pub const MAX_STANDARD_TX_SIGOPS_COST: i64 = 16_000;
pub const MAX_OP_RETURN_RELAY: usize = 83;
pub const DEFAULT_MIN_RELAY_FEE_PER_KB: i64 = 1_000;
pub const MAX_MEMPOOL_TXS: usize = 50_000;
/// Poids total du mempool au plus : dix blocs pleins.
pub const MAX_MEMPOOL_WEIGHT: usize = 10 * params::MAX_BLOCK_WEIGHT;

/// Transactions non confirmées au plus dans une même lignée : une transaction et ses ancêtres,
/// une transaction et ses descendants.
pub const MAX_CHAIN: usize = 25;
/// Et leur poids total au plus.
pub const MAX_CHAIN_WEIGHT: usize = 404_000;
/// Place prévue pour un envoi du portefeuille dans le calcul du prix d'entrée (plus de cent
/// entrées).
const TYPICAL_WEIGHT: usize = 40_000;
/// Éléments de témoin au plus par entrée d'une transaction relayée (comme Bitcoin Core) : des
/// milliers d'éléments vides tiennent en peu d'octets mais occupent beaucoup de mémoire.
const MAX_WITNESS_ITEMS: usize = 100;
/// Taux ajouté au prix d'entrée après chaque éviction, en unités par millier de vB.
const INCREMENTAL_FEE: u64 = 1_000;
/// Le prix d'entrée relevé par les évictions baisse de moitié à chaque période.
const FLOOR_HALF_LIFE: Duration = Duration::from_secs(3 * 3600);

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

pub(crate) fn dust_threshold(spk: &[u8]) -> i64 {
    if spk.first() == Some(&0x6a) {
        return 0;
    }
    let is_witness = (spk.len() == 22 || spk.len() == 34) && spk[0] == 0x00;
    let spend_size = if is_witness { 67 } else { 148 };
    let total_size = 8 + 1 + spk.len() + spend_size;
    (total_size as i64 * 3 * DEFAULT_MIN_RELAY_FEE_PER_KB) / 1000
}

/// Refus d'une transaction dont une signature ou un script est faux.
pub const BAD_SCRIPT: &str = "mandatory-script-verify-flag-failed";

/// Refus d'une transaction valable dans un bloc, mais que nos règles de relais écartent.
pub const ODD_SCRIPT: &str = "non-mandatory-script-verify-flag";

/// Politique de standardisation (`IsStandardTx`).
pub fn is_standard_tx(tx: &Transaction) -> Result<(), &'static str> {
    if tx.version < 1 || tx.version > 2 {
        return Err("non-standard-version");
    }
    if tx.weight() > MAX_STANDARD_TX_WEIGHT {
        return Err("tx-size");
    }
    if tx.witnesses.iter().any(|w| w.len() > MAX_WITNESS_ITEMS) {
        return Err("bad-witness-nonstandard");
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

fn check_maturity(coin: &Coin, chain_height: u32) -> Result<(), &'static str> {
    let next = chain_height + 1;
    if coin.coinbase && next.saturating_sub(coin.height) < params::coinbase_maturity(next) {
        return Err("bad-txns-premature-spend-of-coinbase");
    }
    Ok(())
}

/// Verrou relatif (BIP68) d'une entrée dont la pièce date de `coin_height`, pour le bloc
/// suivant. Les verrous en temps ne sont pas relayés (politique) : ils demanderaient la
/// médiane des temps à la hauteur de chaque pièce.
fn check_relative_lock(
    tx: &Transaction,
    sequence: u32,
    coin_height: u32,
    chain_height: u32,
) -> Result<(), &'static str> {
    if (tx.version as u32) < 2 || sequence & params::SEQUENCE_LOCKTIME_DISABLE_FLAG != 0 {
        return Ok(());
    }
    let blocks = sequence & params::SEQUENCE_LOCKTIME_MASK;
    if sequence & params::SEQUENCE_LOCKTIME_TYPE_FLAG != 0
        || coin_height.saturating_add(blocks) > chain_height + 1
    {
        return Err("non-BIP68-final");
    }
    Ok(())
}

pub struct Mempool {
    entries: HashMap<Hash256, MempoolEntry>,
    spent: HashMap<OutPoint, Hash256>,
    /// Transactions du mempool qui dépensent une sortie de la clé.
    children: HashMap<Hash256, HashSet<Hash256>>,
    /// Frais et poids de chaque transaction avec tous ses descendants.
    packages: HashMap<Hash256, (i64, usize)>,
    /// Transactions par valeur croissante (`score`) : ordre d'éviction.
    by_score: BTreeSet<(u64, Hash256)>,
    /// Taux minimum depuis la dernière éviction, et l'heure de celle-ci.
    floor: Option<(u64, Instant)>,
    total_weight: usize,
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
            children: HashMap::new(),
            packages: HashMap::new(),
            by_score: BTreeSet::new(),
            floor: None,
            total_weight: 0,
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

    /// Indique si une sortie est dépensée dans le mempool local.
    pub fn is_spent(&self, outpoint: &OutPoint) -> bool {
        self.spent.contains_key(outpoint)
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
        let weight = tx.weight();
        if !self.has_room(weight) && self.entries.is_empty() {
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

            check_maturity(&coin, chain_height)?;
            check_relative_lock(&tx, inp.sequence, coin.height, chain_height)?;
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
        let rate = ((fee as u128 * 1000) / vsize as u128) as u64;
        if rate < self.min_rate() {
            return Err("mempool-min-fee-not-met");
        }
        let ancestors = self.check_chain(&depends, weight)?;
        // Avant les scripts : une transaction trop peu payée est refusée à peu de frais.
        let evicted = self.plan_eviction(weight, rate, &ancestors)?;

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
            if script::verify_input(&tx, n, spk, *amount, STANDARD_SCRIPT_FLAGS).is_err() {
                // Permis dans un bloc mais pas par nos règles de relais ?
                let ok = script::verify_input(&tx, n, spk, *amount, CONSENSUS_FLAGS).is_ok();
                return Err(if ok { ODD_SCRIPT } else { BAD_SCRIPT });
            }
        }

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for (score, old) in &evicted {
            // Entrer après une éviction coûte plus que ce qui vient de sortir : remplir le
            // mempool en boucle se paie de plus en plus cher.
            let min = self.min_rate().max(score + INCREMENTAL_FEE);
            self.floor = Some((min, Instant::now()));
            self.remove_with_descendants(old);
        }
        self.insert(MempoolEntry {
            txid,
            tx,
            fee,
            weight,
            vsize,
            sigops_cost,
            time_added: now,
            depends,
        });
        Ok(txid)
    }

    /// Remet une entrée sortie de ce mempool par `take_ordered` (parents d'abord), sur une
    /// autre chaîne : seuls l'existence, la maturité et les verrous de ses entrées ont pu
    /// changer. Montants et scripts sont engagés par les txid dépensés : rien à recalculer.
    pub fn readmit<M: CoinMap>(
        &mut self,
        mut entry: MempoolEntry,
        coins: &mut M,
        chain_height: u32,
        mtp: u32,
    ) -> Result<(), &'static str> {
        if !entry.tx.is_final(chain_height + 1, mtp) {
            return Err("non-final");
        }
        if self.entries.contains_key(&entry.txid) {
            return Err("txn-already-in-mempool");
        }
        if !self.has_room(entry.weight) {
            return Err("mempool-full");
        }
        entry.depends.clear();
        for inp in &entry.tx.inputs {
            if self.spent.contains_key(&inp.prevout) {
                return Err("txn-mempool-conflict");
            }
            let height = if self.entries.contains_key(&inp.prevout.txid) {
                if !entry.depends.contains(&inp.prevout.txid) {
                    entry.depends.push(inp.prevout.txid);
                }
                chain_height + 1
            } else {
                let coin = coins
                    .get_coin(&inp.prevout)
                    .map_err(|_| "utxo-error")?
                    .ok_or("missing-inputs")?;
                check_maturity(&coin, chain_height)?;
                coin.height
            };
            check_relative_lock(&entry.tx, inp.sequence, height, chain_height)?;
        }
        self.check_chain(&entry.depends, entry.weight)?;
        self.insert(entry);
        Ok(())
    }

    fn has_room(&self, weight: usize) -> bool {
        self.entries.len() < MAX_MEMPOOL_TXS && self.total_weight + weight <= MAX_MEMPOOL_WEIGHT
    }

    /// Taux minimum pour entrer, relevé par les évictions récentes.
    fn min_rate(&self) -> u64 {
        match self.floor {
            Some((rate, at))
                if self.total_weight >= MAX_MEMPOOL_WEIGHT / 2
                    || self.entries.len() >= MAX_MEMPOOL_TXS / 2 =>
            {
                let halvings = at.elapsed().as_secs() / FLOOR_HALF_LIFE.as_secs();
                rate.checked_shr(halvings as u32).unwrap_or(0)
            }
            _ => 0,
        }
    }

    /// Taux à payer pour entrer maintenant, en unités par millier de vB : le minimum ordinaire,
    /// ou plus que la moins bonne transaction si le mempool est plein.
    pub fn entry_rate(&self) -> u64 {
        let mut rate = self.min_rate().max(self.min_relay_fee_per_kb as u64);
        if !self.has_room(TYPICAL_WEIGHT) {
            // Mieux que la dernière des transactions à retirer pour lui faire de la place.
            let last = match self.plan_eviction(TYPICAL_WEIGHT, u64::MAX, &HashSet::new()) {
                Ok(plan) => plan.last().map(|(score, _)| *score),
                Err(_) => self.by_score.last().map(|(score, _)| *score),
            };
            rate = rate.max(last.unwrap_or(0) + INCREMENTAL_FEE);
        }
        rate
    }

    /// Ancêtres dans le mempool de transactions dépendant de `parents`, eux compris.
    fn ancestors(&self, parents: &[Hash256]) -> HashSet<Hash256> {
        let mut out = HashSet::new();
        let mut stack = parents.to_vec();
        while let Some(txid) = stack.pop() {
            if let Some(e) = self.entries.get(&txid) {
                if out.insert(txid) {
                    stack.extend(&e.depends);
                }
            }
        }
        out
    }

    /// Ancêtres d'une nouvelle transaction de poids `weight` dépendant de `parents`, si
    /// `MAX_CHAIN` et `MAX_CHAIN_WEIGHT` restent respectés pour elle comme pour eux.
    fn check_chain(
        &self,
        parents: &[Hash256],
        weight: usize,
    ) -> Result<HashSet<Hash256>, &'static str> {
        let too_long = Err("too-long-mempool-chain");
        if parents.len() >= MAX_CHAIN {
            return too_long;
        }
        let ancestors = self.ancestors(parents);
        let above: usize = ancestors.iter().map(|a| self.entries[a].weight).sum();
        if ancestors.len() >= MAX_CHAIN
            || (!ancestors.is_empty() && above + weight > MAX_CHAIN_WEIGHT)
        {
            return too_long;
        }
        for a in &ancestors {
            if self.packages[a].1 + weight > MAX_CHAIN_WEIGHT {
                return too_long;
            }
            let mut family = HashSet::from([*a]);
            let mut stack = vec![*a];
            while let Some(txid) = stack.pop() {
                for c in self.children.get(&txid).into_iter().flatten() {
                    if family.insert(*c) {
                        stack.push(*c);
                    }
                }
                if family.len() >= MAX_CHAIN {
                    return too_long;
                }
            }
        }
        Ok(ancestors)
    }

    /// Valeur d'une transaction pour l'éviction : son taux, ou celui de l'ensemble formé avec
    /// ses descendants s'il est meilleur. Un petit enfant bien payé ne protège donc pas un gros
    /// parent bon marché.
    fn score(&self, txid: &Hash256) -> u64 {
        let (fee, weight) = self.packages[txid];
        let package = (fee as u128 * 4_000 / weight.max(1) as u128) as u64;
        self.entries[txid].fee_rate_sat_per_kb().max(package)
    }

    /// Transactions à retirer (avec leurs descendants), et leur valeur, pour faire de la place
    /// à une transaction payée `rate` : les moins bonnes d'abord, jamais un de ses ancêtres
    /// (`keep`) ni une transaction qui vaut autant qu'elle. Ne modifie rien.
    fn plan_eviction(
        &self,
        weight: usize,
        rate: u64,
        keep: &HashSet<Hash256>,
    ) -> Result<Vec<(u64, Hash256)>, &'static str> {
        let mut plan = Vec::new();
        let mut gone: HashSet<Hash256> = HashSet::new();
        let mut freed = 0;
        let mut worst = self.by_score.iter();
        while self.entries.len() - gone.len() >= MAX_MEMPOOL_TXS
            || self.total_weight - freed + weight > MAX_MEMPOOL_WEIGHT
        {
            let Some((score, txid)) = worst.next().filter(|(s, _)| *s < rate) else {
                return Err("mempool-full");
            };
            if keep.contains(txid) || gone.contains(txid) {
                continue;
            }
            plan.push((*score, *txid));
            let mut stack = vec![*txid];
            while let Some(t) = stack.pop() {
                if gone.insert(t) {
                    freed += self.entries[&t].weight;
                    stack.extend(self.children.get(&t).into_iter().flatten());
                }
            }
        }
        Ok(plan)
    }

    /// Ajoute (`sign` = 1) ou retire (-1) `fee` et `weight` aux ensembles des ancêtres.
    fn update_ancestors(&mut self, parents: &[Hash256], sign: i64, fee: i64, weight: usize) {
        for a in self.ancestors(parents) {
            self.by_score.remove(&(self.score(&a), a));
            let p = self.packages.get_mut(&a).unwrap();
            p.0 += sign * fee;
            p.1 = (p.1 as i64 + sign * weight as i64) as usize;
            self.by_score.insert((self.score(&a), a));
        }
    }

    fn insert(&mut self, entry: MempoolEntry) {
        let txid = entry.txid;
        for inp in &entry.tx.inputs {
            self.spent.insert(inp.prevout.clone(), txid);
        }
        for p in &entry.depends {
            self.children.entry(*p).or_default().insert(txid);
        }
        self.update_ancestors(&entry.depends, 1, entry.fee, entry.weight);
        self.total_weight += entry.weight;
        self.packages.insert(txid, (entry.fee, entry.weight));
        self.entries.insert(txid, entry);
        self.by_score.insert((self.score(&txid), txid));
    }

    /// Retire une transaction et tous ses descendants, enfants d'abord.
    fn remove_with_descendants(&mut self, txid: &Hash256) {
        let kids: Vec<Hash256> = self
            .children
            .get(txid)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        for c in kids {
            self.remove_with_descendants(&c); // `MAX_CHAIN` niveaux au plus
        }
        self.remove_entry(txid);
    }

    /// Retire une transaction seule ; ses enfants éventuels n'en dépendent plus. Elle n'a alors
    /// plus d'ancêtre dans le mempool (confirmée après eux), ou plus de descendant.
    fn remove_entry(&mut self, txid: &Hash256) {
        if !self.entries.contains_key(txid) {
            return;
        }
        self.by_score.remove(&(self.score(txid), *txid));
        self.packages.remove(txid);
        let entry = self.entries.remove(txid).unwrap();
        self.total_weight -= entry.weight;
        self.update_ancestors(&entry.depends, -1, entry.fee, entry.weight);
        for inp in &entry.tx.inputs {
            self.spent.remove(&inp.prevout);
        }
        for c in self.children.remove(txid).unwrap_or_default() {
            if let Some(e) = self.entries.get_mut(&c) {
                e.depends.retain(|d| d != txid);
            }
        }
        for p in &entry.depends {
            if let Some(kids) = self.children.get_mut(p) {
                kids.remove(txid);
                if kids.is_empty() {
                    self.children.remove(p);
                }
            }
        }
    }

    /// Vide le mempool et rend ses entrées, les parents avant leurs enfants.
    pub fn take_ordered(&mut self) -> Vec<MempoolEntry> {
        self.spent.clear();
        self.children.clear();
        self.packages.clear();
        self.by_score.clear();
        self.total_weight = 0;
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
            out.extend(entries.remove(&txid));
        }
        out
    }

    /// Retire du mempool les transactions confirmées dans `block` (leurs enfants restent), et
    /// celles qui dépensent les mêmes sorties avec tous leurs descendants.
    pub fn remove_for_block(&mut self, block: &Block) {
        if self.entries.is_empty() {
            return;
        }
        for tx in &block.txs {
            self.remove_entry(&tx.txid());
        }
        for inp in block.txs.iter().flat_map(|tx| &tx.inputs) {
            if let Some(txid) = self.spent.get(&inp.prevout).copied() {
                self.remove_with_descendants(&txid);
            }
        }
    }

    /// Sélectionne des transactions pour un bloc, les mieux payées d'abord parmi celles dont
    /// tous les parents sont déjà pris.
    pub fn select_for_block(&self, max_weight: usize, max_sigops: i64) -> Vec<MempoolEntry> {
        let mut waiting: HashMap<Hash256, usize> = HashMap::new();
        let mut ready: BinaryHeap<(u64, Hash256)> = BinaryHeap::new();
        for e in self.entries.values() {
            if e.depends.is_empty() {
                ready.push((e.fee_rate_sat_per_kb(), e.txid));
            } else {
                waiting.insert(e.txid, e.depends.len());
            }
        }
        let mut selected = Vec::new();
        let mut cur_weight = 0usize;
        let mut cur_sigops = 0i64;
        while let Some((_, txid)) = ready.pop() {
            let entry = &self.entries[&txid];
            if cur_weight + entry.weight > max_weight || cur_sigops + entry.sigops_cost > max_sigops
            {
                continue; // ses descendants ne seront pas pris non plus
            }
            cur_weight += entry.weight;
            cur_sigops += entry.sigops_cost;
            selected.push(entry.clone());
            for c in self.children.get(&txid).into_iter().flatten() {
                let left = waiting.get_mut(c).unwrap();
                *left -= 1;
                if *left == 0 {
                    ready.push((self.entries[c].fee_rate_sat_per_kb(), *c));
                }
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
    fn relative_locks_respected() {
        // Un bloc refuse un verrou relatif non atteint (BIP68) : une telle transaction dans le
        // mempool rendrait invalides tous les blocs minés ici.
        let op = OutPoint {
            txid: [4; 32],
            vout: 0,
        };
        let try_tx = |version: i32, sequence: u32| {
            let mut coins: HashMap<OutPoint, Coin> = HashMap::new();
            coins.insert(
                op.clone(),
                Coin {
                    value: 100_000,
                    height: 10,
                    coinbase: false,
                    script: vec![0x51],
                },
            );
            let tx = Transaction {
                version,
                inputs: vec![TxIn {
                    prevout: op.clone(),
                    script_sig: vec![],
                    sequence,
                }],
                outputs: vec![TxOut {
                    value: 50_000,
                    script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
                }],
                witnesses: vec![],
                lock_time: 0,
            };
            Mempool::new().accept_tx(tx, &mut coins, 14, 0).map(|_| ())
        };
        let refused = Err("non-BIP68-final");
        assert_eq!(try_tx(2, 5), Ok(())); // 10 + 5 = bloc suivant (15)
        assert_eq!(try_tx(2, 6), refused);
        assert_eq!(try_tx(1, 6), Ok(())); // version 1 : pas de verrou relatif
        assert_eq!(try_tx(2, 0x8000_0006), Ok(())); // verrou désactivé
        assert_eq!(try_tx(2, 0x0040_0001), refused); // en temps : refusé par politique
    }

    #[test]
    fn readmit_keeps_the_entry_and_checks_inputs() {
        let op = OutPoint {
            txid: [4; 32],
            vout: 0,
        };
        let mut coins: HashMap<OutPoint, Coin> = HashMap::new();
        coins.insert(
            op.clone(),
            Coin {
                value: 100_000,
                height: 10,
                coinbase: false,
                script: vec![0x51],
            },
        );
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: op,
                script_sig: vec![],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: 50_000,
                script_pubkey: crate::address::p2wpkh_script(&[5; 20]),
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let mut m = Mempool::new();
        let weight = tx.weight();
        m.accept_tx(tx, &mut coins, 14, 0).unwrap();
        assert_eq!(m.total_weight, weight);
        let e = m.take_ordered().remove(0);
        assert_eq!(m.total_weight, 0);
        m.readmit(e, &mut coins, 14, 0).unwrap();
        assert_eq!((m.len(), m.total_weight), (1, weight));
        let e = m.take_ordered().remove(0);
        assert_eq!(e.fee, 50_000);
        coins.clear();
        assert!(m.readmit(e, &mut coins, 14, 0).is_err());
        assert!(m.is_empty());
    }

    #[test]
    fn mempool_weight_is_capped() {
        let mut m = Mempool::new();
        m.total_weight = MAX_MEMPOOL_WEIGHT;
        let mut coins: HashMap<OutPoint, Coin> = HashMap::new();
        let tx = Transaction {
            version: 2,
            inputs: vec![],
            outputs: vec![],
            witnesses: vec![],
            lock_time: 0,
        };
        assert_eq!(m.accept_tx(tx, &mut coins, 1, 0), Err("mempool-full"));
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
        let order: Vec<u32> = m.take_ordered().iter().map(|e| e.tx.lock_time).collect();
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

    /// P2SH de `OP_TRUE` : sortie standard, dépensable sans signature.
    fn open_spk() -> Vec<u8> {
        let h: [u8; 20] = Ripemd160::digest(Sha256::digest([0x51u8])).into();
        [&[0xa9, 20][..], &h, &[0x87]].concat()
    }

    fn open_tx(prev: OutPoint, value: i64) -> Transaction {
        Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: prev,
                script_sig: vec![1, 0x51],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value,
                script_pubkey: open_spk(),
            }],
            witnesses: vec![],
            lock_time: 0,
        }
    }

    fn out0(txid: Hash256) -> OutPoint {
        OutPoint { txid, vout: 0 }
    }

    /// `n` pièces confirmées de 1 000 000, de txid `[i; 32]`.
    fn open_coins(n: u8) -> HashMap<OutPoint, Coin> {
        (1..=n)
            .map(|i| {
                let coin = Coin {
                    value: 1_000_000,
                    height: 1,
                    coinbase: false,
                    script: open_spk(),
                };
                (out0([i; 32]), coin)
            })
            .collect()
    }

    fn block_of(txs: Vec<Transaction>) -> Block {
        Block {
            header: crate::header::BlockHeader::genesis(),
            txs,
        }
    }

    #[test]
    fn spent_index_tracks_pending_transactions() {
        let mut coins = open_coins(2);
        let mut m = Mempool::new();

        let op = out0([1; 32]);
        let other = out0([2; 32]);

        assert!(!m.is_spent(&op));

        let tx = open_tx(op.clone(), 990_000);
        m.accept_tx(tx.clone(), &mut coins, 10, 0).unwrap();

        assert!(m.is_spent(&op));
        assert!(!m.is_spent(&other));
        assert!(!m.is_spent(&out0(tx.txid())));

        m.remove_for_block(&block_of(vec![tx]));

        assert!(!m.is_spent(&op));
    }

    #[test]
    fn spent_index_tracks_unconfirmed_children() {
        let mut coins = open_coins(1);
        let mut m = Mempool::new();

        let parent = open_tx(out0([1; 32]), 990_000);
        let parent_output = out0(parent.txid());
        let child = open_tx(parent_output.clone(), 980_000);

        m.accept_tx(parent, &mut coins, 10, 0).unwrap();
        m.accept_tx(child, &mut coins, 10, 0).unwrap();

        assert!(m.is_spent(&parent_output));

        m.take_ordered();

        assert!(!m.is_spent(&parent_output));
        assert!(m.is_empty());
    }

    #[test]
    fn spent_index_clears_after_conflicting_block() {
        let mut coins = open_coins(1);
        let mut m = Mempool::new();

        let op = out0([1; 32]);

        let pending = open_tx(op.clone(), 990_000);
        let winner = open_tx(op.clone(), 980_000);

        m.accept_tx(pending, &mut coins, 10, 0).unwrap();

        assert!(m.is_spent(&op));

        m.remove_for_block(&block_of(vec![winner]));

        assert!(!m.is_spent(&op));
        assert!(m.is_empty());
    }

    #[test]
    fn unconfirmed_chains_are_bounded() {
        let mut coins = open_coins(1);
        let mut m = Mempool::new();
        let mut prev = [1; 32];
        let mut accepted = 0;
        for i in 1..=60 {
            let tx = open_tx(out0(prev), 1_000_000 - 1_000 * i);
            prev = tx.txid();
            match m.accept_tx(tx, &mut coins, 10, 0) {
                Ok(_) => accepted += 1,
                Err(e) => {
                    assert_eq!(e, "too-long-mempool-chain");
                    break;
                }
            }
        }
        assert_eq!(accepted, 25);
    }

    #[test]
    fn selection_is_fast_on_long_chains() {
        let id = |i: u32| {
            let mut h = [0u8; 32];
            h[..4].copy_from_slice(&i.to_le_bytes());
            h
        };
        let mut m = Mempool::new();
        for i in 0..9_000u32 {
            m.insert(MempoolEntry {
                txid: id(i),
                tx: open_tx(out0(id(i)), 1_000),
                fee: i as i64, // l'enfant paie toujours plus que son parent : pire cas
                weight: 400,
                vsize: 100,
                sigops_cost: 0,
                time_added: 0,
                depends: if i % 25 == 0 { vec![] } else { vec![id(i - 1)] },
            });
        }
        let t0 = std::time::Instant::now();
        let sel = m.select_for_block(4_000_000, 80_000);
        let took = t0.elapsed();
        assert_eq!(sel.len(), 9_000);
        let mut seen = HashSet::new();
        for e in &sel {
            assert!(e.depends.iter().all(|d| seen.contains(d)));
            seen.insert(e.txid);
        }
        assert!(took < std::time::Duration::from_millis(300), "{took:?}");
    }

    #[test]
    fn selection_takes_the_best_fees_first() {
        let mut coins = open_coins(3);
        let mut m = Mempool::new();
        for (i, fee) in [(1u8, 5_000), (2, 90_000), (3, 20_000)] {
            m.accept_tx(open_tx(out0([i; 32]), 1_000_000 - fee), &mut coins, 10, 0)
                .unwrap();
        }
        let one = m.entries.values().next().unwrap().weight;
        let fees: Vec<i64> = m
            .select_for_block(2 * one, 80_000)
            .iter()
            .map(|e| e.fee)
            .collect();
        assert_eq!(fees, vec![90_000, 20_000]);
    }

    #[test]
    fn full_mempool_makes_room_for_better_fees() {
        let mut coins = open_coins(4);
        let mut m = Mempool::new();
        // Une dépendance bon marché, une autre transaction mieux payée.
        let cheap = open_tx(out0([1; 32]), 998_000);
        let cheap_child = open_tx(out0(cheap.txid()), 997_000);
        let good = open_tx(out0([2; 32]), 950_000);
        for tx in [&cheap, &cheap_child, &good] {
            m.accept_tx(tx.clone(), &mut coins, 10, 0).unwrap();
        }
        m.total_weight = MAX_MEMPOOL_WEIGHT; // plein
        let poor = open_tx(out0([3; 32]), 999_100);
        assert_eq!(m.accept_tx(poor, &mut coins, 10, 0), Err("mempool-full"));
        assert_eq!(m.len(), 3, "un refus ne retire rien");
        let rich = open_tx(out0([4; 32]), 900_000);
        m.accept_tx(rich.clone(), &mut coins, 10, 0).unwrap();
        assert!(m.contains(&rich.txid()) && m.contains(&good.txid()));
        // L'enfant part d'abord : un parent ne part jamais avant ses enfants.
        assert!(m.contains(&cheap.txid()) && !m.contains(&cheap_child.txid()));
        assert_eq!(m.total_weight, MAX_MEMPOOL_WEIGHT);
    }

    #[test]
    fn child_of_a_confirmed_tx_stays_and_conflicts_leave() {
        let mut coins = open_coins(2);
        let mut m = Mempool::new();
        let parent = open_tx(out0([1; 32]), 990_000);
        let child = open_tx(out0(parent.txid()), 980_000);
        let loser = open_tx(out0([2; 32]), 990_000);
        let loser_child = open_tx(out0(loser.txid()), 980_000);
        for tx in [&parent, &child, &loser, &loser_child] {
            m.accept_tx(tx.clone(), &mut coins, 10, 0).unwrap();
        }
        let winner = open_tx(out0([2; 32]), 970_000);
        m.remove_for_block(&block_of(vec![parent, winner]));
        assert_eq!(m.txids(), vec![child.txid()]);
        assert!(m.get(&child.txid()).unwrap().depends.is_empty());
        assert_eq!(m.total_weight, child.weight());
        assert_eq!(m.select_for_block(4_000_000, 80_000).len(), 1);
    }

    #[test]
    fn small_rich_child_does_not_protect_a_big_cheap_parent() {
        let mut coins = open_coins(2);
        let mut m = Mempool::new();
        let mut big = open_tx(out0([1; 32]), 1_000);
        big.outputs = vec![big.outputs[0].clone(); 900]; // environ 29 000 vB
        big.outputs[0].value = 1_000_000 - 899_000 - 30_000;
        let child = open_tx(out0(big.txid()), big.outputs[0].value - 20_000);
        for tx in [&big, &child] {
            m.accept_tx(tx.clone(), &mut coins, 10, 0).unwrap();
        }
        m.total_weight = MAX_MEMPOOL_WEIGHT;
        // Bien mieux payée que l'ensemble, un peu moins que l'enfant seul.
        let new = open_tx(out0([2; 32]), 1_000_000 - 10_000);
        m.accept_tx(new.clone(), &mut coins, 10, 0).unwrap();
        assert_eq!(m.txids(), vec![new.txid()]);
    }

    #[test]
    fn each_eviction_raises_the_entry_price() {
        let mut coins = open_coins(3);
        let mut m = Mempool::new();
        m.accept_tx(open_tx(out0([1; 32]), 990_000), &mut coins, 10, 0)
            .unwrap();
        m.total_weight = MAX_MEMPOOL_WEIGHT;
        m.accept_tx(open_tx(out0([2; 32]), 980_000), &mut coins, 10, 0)
            .unwrap();
        // De la place se libère : le prix de la transaction évincée ne suffit plus pour autant.
        m.total_weight = MAX_MEMPOOL_WEIGHT - 10_000;
        let same = open_tx(out0([3; 32]), 990_000);
        assert_eq!(
            m.accept_tx(same.clone(), &mut coins, 10, 0),
            Err("mempool-min-fee-not-met")
        );
        // Mempool à moitié vide : retour au prix ordinaire.
        m.total_weight = MAX_MEMPOOL_WEIGHT / 4;
        m.accept_tx(same, &mut coins, 10, 0).unwrap();
    }

    #[test]
    fn unconfirmed_chain_weight_is_bounded() {
        let mut coins = open_coins(1);
        let mut m = Mempool::new();
        let mut big = open_tx(out0([1; 32]), 1_000);
        big.outputs = vec![big.outputs[0].clone(); 900];
        big.outputs[0].value = 1_000_000 - 899_000 - 30_000;
        m.accept_tx(big.clone(), &mut coins, 10, 0).unwrap();
        m.packages.get_mut(&big.txid()).unwrap().1 = MAX_CHAIN_WEIGHT;
        let child = open_tx(out0(big.txid()), 50_000);
        assert_eq!(
            m.accept_tx(child, &mut coins, 10, 0),
            Err("too-long-mempool-chain")
        );
    }

    #[test]
    fn entry_price_holds_when_full_by_count() {
        let mut coins = open_coins(1);
        let mut m = Mempool::new();
        for i in 0..MAX_MEMPOOL_TXS as u32 / 2 + 1 {
            let mut txid = [9u8; 32];
            txid[..4].copy_from_slice(&i.to_le_bytes());
            m.insert(MempoolEntry {
                txid,
                tx: open_tx(out0(txid), 1_000),
                fee: 1_000,
                weight: 400,
                vsize: 100,
                sigops_cost: 0,
                time_added: 0,
                depends: vec![],
            });
        }
        assert!(m.total_weight < MAX_MEMPOOL_WEIGHT / 2);
        m.floor = Some((1_000_000, Instant::now()));
        assert_eq!(
            m.accept_tx(open_tx(out0([1; 32]), 990_000), &mut coins, 10, 0),
            Err("mempool-min-fee-not-met")
        );
    }

    #[test]
    fn advertised_rate_is_enough_to_enter() {
        let mut coins = open_coins(3);
        let mut m = Mempool::new();
        assert_eq!(m.entry_rate(), DEFAULT_MIN_RELAY_FEE_PER_KB as u64);
        for (i, fee) in [(1u8, 5_000), (2, 9_000)] {
            m.accept_tx(open_tx(out0([i; 32]), 1_000_000 - fee), &mut coins, 10, 0)
                .unwrap();
        }
        m.total_weight = MAX_MEMPOOL_WEIGHT;
        let vsize = open_tx(out0([3; 32]), 0).vsize() as i64;
        let fee = (m.entry_rate() as i64 * vsize + 999) / 1000;
        assert!(fee > 5_000, "{fee}");
        m.accept_tx(open_tx(out0([3; 32]), 1_000_000 - fee), &mut coins, 10, 0)
            .unwrap();
    }

    #[test]
    fn advertised_rate_covers_several_evictions() {
        // Une petite transaction bon marché ne doit pas cacher le vrai prix d'entrée.
        let mut coins = open_coins(4);
        let mut m = Mempool::new();
        for (i, fee) in [(1u8, 200), (2, 9_000), (3, 9_000)] {
            m.accept_tx(open_tx(out0([i; 32]), 1_000_000 - fee), &mut coins, 10, 0)
                .unwrap();
        }
        m.total_weight = MAX_MEMPOOL_WEIGHT;
        let mut tx = open_tx(out0([4; 32]), 0);
        tx.outputs = vec![tx.outputs[0].clone(); 3];
        let fee = (m.entry_rate() as i64 * tx.vsize() as i64 + 999) / 1000;
        for o in &mut tx.outputs {
            o.value = (1_000_000 - fee) / 3;
        }
        m.accept_tx(tx, &mut coins, 10, 0).unwrap();
    }

    #[test]
    fn huge_witness_stacks_are_not_relayed() {
        let mut coins = open_coins(1);
        let mut tx = open_tx(out0([1; 32]), 900_000);
        tx.witnesses = vec![vec![vec![]; 101]];
        assert_eq!(
            Mempool::new().accept_tx(tx, &mut coins, 10, 0),
            Err("bad-witness-nonstandard")
        );
    }
}
