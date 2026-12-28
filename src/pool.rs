//! Serveur Stratum v1 solo, derrière l'interface `TemplateSource` (`LocalTemplateSource`
//! sur le nœud).

use crate::block::{encode_bip34_height, merkle_root, Block};
use crate::header::{sha256d, BlockHeader, Hash256};
use crate::mining::{from_hex, to_hex, BlockTemplate, TemplateSource};
use crate::params;
use crate::pow::{pow_hash, U256};
use crate::tx::{Transaction, TxOut};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub listen_addr: String,
    /// Écoute pour les mineurs venus par un relais (`--stratum-relay`), sur cette machine.
    pub relay_addr: Option<String>,
    pub payout_script: Vec<u8>,
    pub fee_script: Option<Vec<u8>>,
    /// Difficulté de départ des parts (`--diff`).
    pub share_difficulty: f64,
    /// Plancher de difficulté des parts (`--min-diff`, 256 par défaut).
    pub min_difficulty: f64,
    pub pool_tag: Vec<u8>,
}

/// Le BM1370 (Bitaxe Gamma) ne rapporte aucune part sous la difficulté 256.
pub const DEFAULT_MIN_DIFFICULTY: f64 = 256.0;
/// Code d'erreur Stratum d'une part sur un job périmé.
pub const STALE_SHARE_CODE: i64 = 21;
/// Code d'erreur Stratum d'une part déjà reçue.
pub const DUPLICATE_SHARE_CODE: i64 = 22;
/// Connexions au plus, en tout et par machine.
pub const MAX_CLIENTS: usize = 256;
pub const MAX_CLIENTS_PER_IP: usize = 64;
/// Mineurs venus par un relais, tous vus à la même adresse : comptés à part de ceux de la maison.
const MAX_RELAYED: usize = 192;
/// Relais plein : un mineur sans part acceptée depuis ce délai laisse sa place.
const RELAYED_IDLE: Duration = Duration::from_secs(600);
/// Parts fausses d'affilée avant de couper un mineur venu par un relais.
const MAX_BAD_SHARES: u32 = 100;
/// Messages au plus par période d'un mineur venu par un relais ; au-delà, il est coupé.
const MAX_MESSAGES: u32 = 200;
const MESSAGE_PERIOD: Duration = Duration::from_secs(10);
/// Longueur au plus du nom `ADRESSE.worker`.
const MAX_USERNAME: usize = 128;
/// Ligne la plus longue acceptée d'un mineur (un message normal tient en 500 octets).
const MAX_LINE: usize = 16 * 1024;
/// Messages en attente au plus pour un mineur ; au-delà, il est coupé.
const MAX_QUEUED: usize = 64;
/// Temps laissé pour s'identifier. Ensuite le silence est permis : un ESP32 peut rester des jours
/// sans trouver de part.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
const RELAYED_LOGIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// Temps au plus pour qu'un mineur reçoive un message entier.
const WRITE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// Mineurs suivis au plus dans les statistiques.
const MAX_MINERS: usize = 1_000;
/// Derniers blocs trouvés gardés en mémoire.
const MAX_BLOCKS_KEPT: usize = 1_000;

#[derive(Debug, Clone)]
pub struct StratumJob {
    pub job_id: String,
    /// Partagé entre tous les mineurs : un bloc plein pèse plusieurs Mo.
    pub template: Arc<BlockTemplate>,
    pub coinb1: Vec<u8>,
    pub coinb2: Vec<u8>,
    pub merkle_branch: Vec<Hash256>,
    pub extranonce2_size: usize,
    /// Difficulté exacte associée à ce job (les jobs précédents restent valides).
    pub share_difficulty: f64,
}

/// Construit `(coinb1, coinb2)` en découpant la coinbase autour de `extranonce1 (4) + extranonce2 (4)`.
pub fn build_coinbase_parts(
    tpl: &BlockTemplate,
    payout_script: &[u8],
    pool_tag: &[u8],
    extranonce_total_len: usize,
) -> (Vec<u8>, Vec<u8>) {
    coinbase_parts(tpl, payout_script, pool_tag, extranonce_total_len, None)
}

pub(crate) fn pool_fee(reward: i64, fee_script: Option<&[u8]>) -> i64 {
    if fee_script.is_some() {
        reward / 50
    } else {
        0
    }
}

fn coinbase_parts(
    tpl: &BlockTemplate,
    payout_script: &[u8],
    pool_tag: &[u8],
    extranonce_total_len: usize,
    fee_script: Option<&[u8]>,
) -> (Vec<u8>, Vec<u8>) {
    let mut height_push = encode_bip34_height(tpl.height);
    if !pool_tag.is_empty() {
        height_push.push(pool_tag.len().min(75) as u8);
        height_push.extend_from_slice(&pool_tag[..pool_tag.len().min(75)]);
    }
    let total_sig_len = height_push.len() + extranonce_total_len;

    let mut coinb1 = Vec::new();
    coinb1.extend_from_slice(&1i32.to_le_bytes()); // version
    coinb1.push(1); // vin count
    coinb1.extend_from_slice(&[0u8; 32]); // null txid
    coinb1.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // vout
    coinb1.push(total_sig_len as u8); // scriptSig len (< 0x4c)
    coinb1.extend_from_slice(&height_push);

    let fee = pool_fee(tpl.coinbasevalue, fee_script);
    let mut outputs = vec![TxOut {
        value: tpl.coinbasevalue - fee,
        script_pubkey: payout_script.to_vec(),
    }];
    if let Some(script) = fee_script.filter(|_| fee > 0) {
        outputs.push(TxOut {
            value: fee,
            script_pubkey: script.to_vec(),
        });
    }
    if let Some(ref wc) = tpl.default_witness_commitment {
        outputs.push(TxOut {
            value: 0,
            script_pubkey: wc.clone(),
        });
    }
    let mut coinb2 = Vec::new();
    coinb2.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // sequence
    coinb2.push(outputs.len() as u8);
    for out in outputs {
        coinb2.extend_from_slice(&out.value.to_le_bytes());
        coinb2.push(out.script_pubkey.len() as u8);
        coinb2.extend_from_slice(&out.script_pubkey);
    }
    coinb2.extend_from_slice(&0u32.to_le_bytes()); // lock_time
    (coinb1, coinb2)
}

/// Calcule la branche de Merkle d'un template (nœuds frères de la coinbase).
pub fn build_merkle_branch(txids: impl Iterator<Item = Hash256>) -> Vec<Hash256> {
    let mut branch = Vec::new();
    let mut level: Vec<Hash256> = std::iter::once([0u8; 32]).chain(txids).collect();
    while level.len() > 1 {
        branch.push(level[1]);
        if level.len() % 2 == 1 {
            let last = *level.last().unwrap();
            level.push(last);
        }
        let mut next = Vec::with_capacity(level.len() / 2);
        for chunk in level.chunks(2) {
            let mut buf = [0u8; 64];
            buf[..32].copy_from_slice(&chunk[0]);
            buf[32..].copy_from_slice(&chunk[1]);
            next.push(sha256d(&buf));
        }
        level = next;
    }
    branch
}

impl StratumJob {
    pub fn from_template(
        job_id: String,
        tpl: impl Into<Arc<BlockTemplate>>,
        cfg: &PoolConfig,
    ) -> Self {
        Self::from_template_for_miner(
            job_id,
            tpl,
            &cfg.payout_script,
            &cfg.pool_tag,
            cfg.share_difficulty,
            cfg.fee_script.as_deref(),
        )
    }

    fn from_template_for_miner(
        job_id: String,
        tpl: impl Into<Arc<BlockTemplate>>,
        payout_script: &[u8],
        pool_tag: &[u8],
        share_difficulty: f64,
        fee_script: Option<&[u8]>,
    ) -> Self {
        let extranonce2_size = 4usize;
        let tpl = tpl.into();
        let (coinb1, coinb2) = coinbase_parts(&tpl, payout_script, pool_tag, 8, fee_script);
        let merkle_branch = build_merkle_branch(tpl.transactions.iter().map(|t| t.txid));
        StratumJob {
            job_id,
            template: tpl,
            coinb1,
            coinb2,
            merkle_branch,
            extranonce2_size,
            share_difficulty,
        }
    }

    pub fn notify_params(&self, clean_jobs: bool) -> Value {
        let branches: Vec<String> = self.merkle_branch.iter().map(|b| to_hex(b)).collect();
        // Stratum : hash interne dont chaque mot de 4 octets est inversé (comme cgminer `flip32`).
        let mut prev_be: Vec<u8> = self.template.previousblockhash.to_vec();
        for w in prev_be.chunks_mut(4) {
            w.reverse();
        }
        json!([
            self.job_id,
            to_hex(&prev_be),
            to_hex(&self.coinb1),
            to_hex(&self.coinb2),
            branches,
            format!("{:08x}", self.template.version),
            format!("{:08x}", self.template.bits),
            format!("{:08x}", self.template.curtime),
            clean_jobs
        ])
    }
}

/// Cible 256 bits big-endian correspondant à une difficulté Stratum (`diff = 1` -> `0x00000000ffff0000...`).
pub fn share_target(diff: f64) -> [u8; 32] {
    let diff1 = U256::from_compact(0x1d00_ffff);
    if diff <= 0.0 {
        return [0xff; 32];
    }
    if diff < 1.0 {
        // diff1 < 2^224 : multiplier par 1/diff (au plus 2^31) ne déborde pas.
        let inv = 1.0 / diff;
        if inv >= (1u64 << 31) as f64 {
            return [0xff; 32];
        }
        return diff1.mul_u64(inv.round() as u64).to_be_bytes();
    }
    let scale = 1_000_000u64;
    let d_scaled = (diff * scale as f64) as u64;
    diff1.mul_u64(scale).div_u64(d_scaled.max(1)).to_be_bytes()
}

// ---------------------------------------------------------------------------------------------
// Comptabilité du pool (PPLNS + soldes)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct MinerStats {
    pub accepted_shares: u64,
    pub rejected_shares: u64,
    /// Connexions ouvertes.
    pub online: usize,
    pub blocks: u64,
    pub last_share: Option<Instant>,
    /// Puissance estimée (hash/s) à `last_share` ; les vieilles parts comptent de moins en moins.
    rate: f64,
}

/// Durée de la moyenne des puissances.
const RATE_WINDOW: f64 = 600.0;

impl MinerStats {
    pub fn hashrate(&self, now: Instant) -> f64 {
        let Some(last) = self.last_share else {
            return 0.0;
        };
        let age = now.saturating_duration_since(last).as_secs_f64();
        self.rate * (-age / RATE_WINDOW).exp()
    }

    fn add_share(&mut self, difficulty: f64, now: Instant) {
        self.rate = self.hashrate(now) + difficulty * 4_294_967_296.0 / RATE_WINDOW;
        self.last_share = Some(now);
        self.accepted_shares += 1;
    }
}

/// Statistiques solo : parts par worker et blocs trouvés (aucun solde ni paiement :
/// la coinbase paie directement le mineur et la commission éventuelle).
#[derive(Default)]
pub struct PoolAccounting {
    fee_percent: u8,
    pub miners: HashMap<String, MinerStats>,
    pub blocks_found: Vec<(u32, Hash256, i64)>,
}

impl PoolAccounting {
    pub(crate) fn with_fee(fee_percent: u8) -> Self {
        PoolAccounting {
            fee_percent,
            ..Default::default()
        }
    }

    fn stats(&mut self, miner: &str) -> Option<&mut MinerStats> {
        if self.miners.len() >= MAX_MINERS && !self.miners.contains_key(miner) {
            // Plein : le plus ancien des mineurs partis laisse sa place.
            let gone = self.miners.iter().filter(|(_, s)| s.online == 0);
            let oldest = gone.min_by_key(|(_, s)| s.last_share)?.0.clone();
            self.miners.remove(&oldest);
        }
        Some(self.miners.entry(miner.to_string()).or_default())
    }

    pub fn record_accepted(&mut self, miner: &str, difficulty: f64) {
        if let Some(s) = self.stats(miner) {
            s.add_share(difficulty, Instant::now());
        }
    }

    pub(crate) fn arrived(&mut self, miner: &str) {
        if let Some(s) = self.stats(miner) {
            s.online += 1;
        }
    }

    pub(crate) fn left(&mut self, miner: &str) {
        if let Some(s) = self.miners.get_mut(miner) {
            s.online = s.online.saturating_sub(1);
            if s.online == 0 && s.accepted_shares == 0 {
                self.miners.remove(miner);
            }
        }
    }

    /// Pour le RPC : totaux de la pool, ou appareils d'une adresse.
    pub fn report(&self, address: Option<&str>) -> Value {
        let now = Instant::now();
        let secs = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t).as_secs());
        let Some(address) = address else {
            let online = self.miners.iter().filter(|(_, s)| s.online > 0);
            let addresses: HashSet<&str> = online.filter_map(|(n, _)| address_of(n)).collect();
            return json!({
                "fee_percent": self.fee_percent,
                "miners": addresses.len(),
                "workers": self.miners.values().map(|s| s.online).sum::<usize>(),
                "hashrate": self.miners.values().map(|s| s.hashrate(now)).fold(0.0, |a, b| a + b),
                "found": self.blocks_found.len(),
                "blocks": self.blocks_found.iter().rev().take(20)
                    .map(|(h, hash, _)| json!({ "height": h,
                        "hash": crate::header::internal_to_hex(hash) }))
                    .collect::<Vec<_>>(),
            });
        };
        let mut mine: Vec<_> = self
            .miners
            .iter()
            .filter(|(n, _)| address_of(n) == Some(address))
            .collect();
        mine.sort_by_key(|(n, _)| n.as_str());
        json!({
            "address": address,
            "hashrate": mine.iter().map(|(_, s)| s.hashrate(now)).fold(0.0, |a, b| a + b),
            "workers": mine.iter().map(|(n, s)| json!({
                "name": n.rsplit_once('.').map_or("", |(_, w)| w),
                "online": s.online > 0, "hashrate": s.hashrate(now),
                "accepted": s.accepted_shares, "rejected": s.rejected_shares,
                "blocks": s.blocks, "last_share": secs(s.last_share),
            })).collect::<Vec<_>>(),
        })
    }

    pub fn record_rejected(&mut self, miner: &str) {
        if let Some(s) = self.stats(miner) {
            s.rejected_shares += 1;
        }
    }

    pub(crate) fn record_block(&mut self, miner: &str, height: u32, hash: Hash256, value: i64) {
        if let Some(s) = self.stats(miner) {
            s.blocks += 1;
        }
        if self.blocks_found.len() >= MAX_BLOCKS_KEPT {
            self.blocks_found.remove(0);
        }
        self.blocks_found.push((height, hash, value));
    }
}

fn address_of(username: &str) -> Option<&str> {
    username.rsplit_once('.').map(|(a, _)| a)
}

// ---------------------------------------------------------------------------------------------
// Serveur Stratum v1
// ---------------------------------------------------------------------------------------------

/// Messages à envoyer à un mineur. Son propre fil les écrit : le serveur n'attend jamais le réseau.
pub struct Outbox {
    queue: SyncSender<Vec<u8>>,
    stream: TcpStream,
}

pub type SharedWriter = Arc<Outbox>;

impl Outbox {
    /// Coupe ce mineur.
    pub(crate) fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    pub fn start(stream: TcpStream) -> std::io::Result<SharedWriter> {
        let (queue, messages) = std::sync::mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED);
        let mut out = stream.try_clone()?;
        std::thread::Builder::new().spawn(move || {
            for m in messages {
                if write_before(&mut out, &m, Instant::now() + WRITE_TIMEOUT).is_err() {
                    // Message coupé en route : la suite serait illisible.
                    let _ = out.shutdown(Shutdown::Both);
                    return;
                }
            }
        })?;
        Ok(Arc::new(Outbox { queue, stream }))
    }
}

/// Temps restant avant `deadline`, ou l'erreur d'attente trop longue.
fn time_left(deadline: Instant) -> std::io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    Ok(left)
}

fn write_before(s: &mut TcpStream, mut data: &[u8], deadline: Instant) -> std::io::Result<()> {
    while !data.is_empty() {
        s.set_write_timeout(Some(time_left(deadline)?))?;
        match s.write(data)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => data = &data[n..],
        }
    }
    Ok(())
}

/// Ligne suivante, entière avant `deadline` ; `None` à la fin de la connexion ou si elle est trop
/// longue.
pub(crate) fn read_line_before(
    r: &mut BufReader<TcpStream>,
    deadline: Option<Instant>,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        r.get_ref()
            .set_read_timeout(deadline.map(time_left).transpose()?)?;
        let got = r.fill_buf()?;
        let end = got.iter().position(|b| *b == b'\n');
        let n = end.map_or(got.len(), |i| i + 1);
        line.extend_from_slice(&got[..n]);
        r.consume(n);
        if n == 0 || line.len() > MAX_LINE {
            return Ok(None);
        }
        if end.is_some() {
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
    }
}

#[derive(Clone)]
struct SessionJob {
    job: StratumJob,
    extranonce1: [u8; 4],
}

struct MinerSession {
    writer: SharedWriter,
    worker_name: String,
    payout_script: Vec<u8>,
    extranonce1: [u8; 4],
    difficulty: f64,
    window_started: Instant,
    window_shares: u32,
    jobs: HashMap<String, SessionJob>,
    /// Parts déjà acceptées sur ces jobs : aucune ne compte deux fois.
    shares: HashSet<Hash256>,
    /// Bits de version que ce mineur peut rouler (BIP310), 0 sans mining.configure.
    version_mask: u32,
    /// Venu par un relais, et heure de sa dernière part (de son arrivée sinon).
    door: Door,
    active: Instant,
}

pub struct PoolState {
    pub cfg: PoolConfig,
    pub source: Box<dyn TemplateSource>,
    /// Verrou pris en dernier : le RPC le lit sans passer par celui de la pool.
    pub accounting: Arc<Mutex<PoolAccounting>>,
    /// Champs conservés pour compatibilité avec les intégrations du nœud.
    pub jobs: HashMap<String, StratumJob>,
    pub current_job_id: Option<String>,
    pub clients: Vec<SharedWriter>,
    /// Jobs indexés par session : aucun job/coinbase n'est partagé entre mineurs.
    sessions: HashMap<u64, MinerSession>,
    current_template: Option<Arc<BlockTemplate>>,
    last_job_at: Instant,
    next_extranonce1: u32,
    next_session_id: u64,
    next_job_seq: u64,
}

const MAX_JOBS_PER_SESSION: usize = 16;
const VARDIFF_TARGET_SECS: f64 = 15.0;

// Une part trop lente fait baisser la difficulté ; une part trop rapide l'augmente.
// Jamais sous `min` (plancher de la puce).
fn vardiff_next_difficulty(current: f64, avg: f64, min: f64) -> f64 {
    let factor = (VARDIFF_TARGET_SECS / avg.max(f64::MIN_POSITIVE)).clamp(0.5, 2.0);
    (current * factor).clamp(min.max(1e-9), 1e12)
}

/// Script de paiement d'un mineur `ADRESSE.worker`. Le mot de passe est ignoré (nœud local,
/// mineur solo) : ESP-Miner envoie « x », rien, ou « d=N ».
pub fn authorize_payout(username: &str, _password: &str) -> Result<Vec<u8>, String> {
    if username.len() > MAX_USERNAME || !username.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("nom trop long ou caractère interdit".into());
    }
    let (address, worker) = username
        .rsplit_once('.')
        .ok_or_else(|| "format attendu ADRESSE.worker".to_string())?;
    if address.is_empty() || worker.is_empty() {
        return Err("worker vide ou adresse absente".into());
    }
    crate::address::script_from_address(address)
}

/// Difficulté du bloc (même échelle que Stratum : `0x1d00ffff` -> 1).
pub fn network_difficulty(bits: u32) -> f64 {
    let exp = (bits >> 24) as i32;
    let mant = (bits & 0x007f_ffff) as f64;
    if mant == 0.0 {
        return f64::MAX;
    }
    0xffff as f64 / mant * 2f64.powi(208 - 8 * (exp - 3))
}

impl PoolState {
    pub fn new(cfg: PoolConfig, source: Box<dyn TemplateSource>) -> Self {
        let accounting = Arc::new(Mutex::new(PoolAccounting {
            fee_percent: if cfg.fee_script.is_some() { 2 } else { 0 },
            ..PoolAccounting::default()
        }));
        PoolState {
            cfg,
            source,
            accounting,
            jobs: HashMap::new(),
            current_job_id: None,
            clients: Vec::new(),
            sessions: HashMap::new(),
            current_template: None,
            last_job_at: Instant::now(),
            next_extranonce1: random_u32(),
            next_session_id: 1,
            next_job_seq: 1,
        }
    }

    fn alloc_extranonce1(&mut self) -> [u8; 4] {
        let v = self.next_extranonce1;
        self.next_extranonce1 = self.next_extranonce1.wrapping_add(1);
        v.to_be_bytes()
    }

    /// Difficulté de départ d'une session : `--diff`, jamais sous `--min-diff`.
    pub fn session_start_difficulty(&self) -> f64 {
        self.cfg
            .share_difficulty
            .max(self.cfg.min_difficulty)
            .max(1e-9)
    }

    fn add_session(
        &mut self,
        writer: SharedWriter,
        worker_name: String,
        payout_script: Vec<u8>,
        extranonce1: [u8; 4],
    ) -> u64 {
        let id = self.next_session_id;
        self.next_session_id = self.next_session_id.wrapping_add(1).max(1);
        let session = MinerSession {
            writer,
            worker_name,
            payout_script,
            extranonce1,
            difficulty: self.session_start_difficulty(),
            window_started: Instant::now(),
            window_shares: 0,
            jobs: HashMap::new(),
            shares: HashSet::new(),
            version_mask: 0,
            door: Door::Home,
            active: Instant::now(),
        };
        self.accounting
            .lock()
            .unwrap()
            .arrived(&session.worker_name);
        self.clients.push(Arc::clone(&session.writer));
        self.sessions.insert(id, session);
        if let Some(tpl) = self.current_template.clone() {
            self.install_session_job(id, tpl, true);
        }
        id
    }

    /// Oublie toutes les sessions de cette connexion.
    fn remove_sessions(&mut self, writer: &SharedWriter) {
        let mut stats = self.accounting.lock().unwrap();
        self.sessions.retain(|_, s| {
            let keep = !Arc::ptr_eq(&s.writer, writer);
            if !keep {
                stats.left(&s.worker_name);
            }
            keep
        });
        self.clients.retain(|w| !Arc::ptr_eq(w, writer));
    }

    /// Coupe le mineur entré par `door` qui n'a rien trouvé depuis le plus longtemps.
    fn cut_idle(&self, door: Door) -> bool {
        let idle = self
            .sessions
            .values()
            .filter(|s| s.door == door && s.active.elapsed() >= RELAYED_IDLE)
            .min_by_key(|s| s.active);
        idle.is_some_and(|s| s.writer.stream.shutdown(Shutdown::Both).is_ok())
    }

    fn set_version_mask(&mut self, session_id: u64, mask: u32) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.version_mask = mask;
        }
    }

    fn install_session_job(&mut self, session_id: u64, tpl: Arc<BlockTemplate>, clean: bool) {
        let seq = self.next_job_seq;
        self.next_job_seq = self.next_job_seq.wrapping_add(1);
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return;
        };
        if clean {
            session.jobs.clear();
            session.shares.clear();
        }
        while session.jobs.len() >= MAX_JOBS_PER_SESSION {
            if let Some(oldest) = session.jobs.keys().min().cloned() {
                session.jobs.remove(&oldest);
            }
        }
        let job_id = format!("{:x}-{:08x}", session_id, seq);
        let tpl_bits = tpl.bits;
        let job = StratumJob::from_template_for_miner(
            job_id.clone(),
            tpl,
            &session.payout_script,
            &self.cfg.pool_tag,
            // Jamais au-dessus du bloc : le mineur jetterait des solutions de bloc.
            session.difficulty.min(network_difficulty(tpl_bits)),
            self.cfg.fee_script.as_deref(),
        );
        session.jobs.insert(
            job_id,
            SessionJob {
                job,
                extranonce1: session.extranonce1,
            },
        );
    }

    fn send_current_job(&self, session_id: u64, clean: bool) {
        if let Some(session) = self.sessions.get(&session_id) {
            if let Some(job) = session.jobs.values().max_by_key(|j| j.job.job_id.clone()) {
                // Difficulté du job juste avant lui (plafonnée par le bloc, elle peut changer).
                let _ = send_json(
                    &session.writer,
                    &json!({"id": null, "method": "mining.set_difficulty", "params": [job.job.share_difficulty]}),
                );
                let _ = send_json(
                    &session.writer,
                    &json!({"id": null, "method": "mining.notify", "params": job.job.notify_params(clean)}),
                );
            }
        }
    }

    pub fn refresh_job(&mut self) -> Result<StratumJob, String> {
        let tpl = Arc::new(self.source.get_block_template()?);
        self.current_template = Some(tpl.clone());
        self.last_job_at = Instant::now();
        let compatibility_job = StratumJob::from_template_for_miner(
            "template-only".into(),
            tpl.clone(),
            &self.cfg.payout_script,
            &self.cfg.pool_tag,
            self.cfg.share_difficulty,
            self.cfg.fee_script.as_deref(),
        );
        self.current_job_id = Some(compatibility_job.job_id.clone());
        self.jobs
            .insert(compatibility_job.job_id.clone(), compatibility_job.clone());
        let ids: Vec<u64> = self.sessions.keys().copied().collect();
        for id in ids {
            self.install_session_job(id, tpl.clone(), true);
            self.send_current_job(id, true);
        }
        // Valeur de retour conservée pour compatibilité de l'API; le job est celui du premier mineur.
        if let Some(s) = self.sessions.values().next() {
            if let Some(j) = s.jobs.values().next() {
                return Ok(j.job.clone());
            }
        }
        Ok(compatibility_job)
    }

    pub fn poll_job(
        &mut self,
        refresh_every: Duration,
    ) -> Result<Option<(StratumJob, bool)>, String> {
        let tpl = Arc::new(self.source.get_block_template()?);
        let new_tip = self
            .current_template
            .as_ref()
            .map(|cur| {
                cur.previousblockhash != tpl.previousblockhash
                    || cur.height != tpl.height
                    // Palier du secours : autre difficulté, ou au moins autre plage d'heures.
                    || (cur.bits, cur.maxtime) != (tpl.bits, tpl.maxtime)
            })
            .unwrap_or(true);
        let refresh = new_tip || self.last_job_at.elapsed() >= refresh_every;
        if !refresh {
            return Ok(None);
        }
        self.current_template = Some(tpl.clone());
        self.last_job_at = Instant::now();
        let job = StratumJob::from_template_for_miner(
            "refresh".into(),
            tpl,
            &self.cfg.payout_script,
            &self.cfg.pool_tag,
            self.cfg.share_difficulty,
            self.cfg.fee_script.as_deref(),
        );
        self.current_job_id = Some(job.job_id.clone());
        self.jobs.insert(job.job_id.clone(), job.clone());
        Ok(Some((job, new_tip)))
    }

    /// Diffuse un template en reconstruisant une coinbase distincte pour chaque session.
    /// Le paramètre `job` est conservé pour compatibilité avec l'ancienne API du nœud.
    pub fn broadcast_job(&mut self, _job: &StratumJob, clean: bool) {
        let Some(tpl) = self.current_template.clone() else {
            return;
        };
        let ids: Vec<u64> = self.sessions.keys().copied().collect();
        for id in ids {
            self.install_session_job(id, tpl.clone(), clean);
            self.send_current_job(id, clean);
        }
    }

    fn submit_session_share(
        &mut self,
        session_id: u64,
        job_id: &str,
        extranonce2_hex: &str,
        ntime_hex: &str,
        nonce_hex: &str,
        version_bits_hex: Option<&str>,
    ) -> Result<bool, String> {
        let (miner, session_job, version_mask) = {
            let session = self.sessions.get(&session_id).ok_or("unauthorized")?;
            // Job inconnu de la session : effacé par un job « clean », donc périmé (code 21).
            let sj = session.jobs.get(job_id).cloned().ok_or("stale")?;
            (session.worker_name.clone(), sj, session.version_mask)
        };
        let job = session_job.job;
        // Part sur un job dont le bloc précédent n'est plus la pointe : périmée. On renvoie
        // tout de suite un job « clean » sur la pointe actuelle.
        if let Some(cur) = &self.current_template {
            if cur.previousblockhash != job.template.previousblockhash {
                self.accounting.lock().unwrap().record_rejected(&miner);
                let tpl = cur.clone();
                self.install_session_job(session_id, tpl, true);
                self.send_current_job(session_id, true);
                return Err("stale".into());
            }
        }
        // BIP310 : version = (version du job & !masque) | (bits & masque). Un bit hors du
        // masque négocié est refusé (il pourrait toucher les 3 bits de tête « 001 »).
        let version = match version_bits_hex {
            None => job.template.version,
            Some(hex) => {
                let bits = u32::from_str_radix(hex, 16).map_err(|_| "bad-version-bits")?;
                if bits & !version_mask != 0 {
                    self.accounting.lock().unwrap().record_rejected(&miner);
                    return Err("bad-version-bits".into());
                }
                ((job.template.version as u32 & !version_mask) | bits) as i32
            }
        };
        let extranonce2 = from_hex(extranonce2_hex).ok_or("bad-extranonce2")?;
        if extranonce2.len() != job.extranonce2_size {
            self.accounting.lock().unwrap().record_rejected(&miner);
            return Err("bad-extranonce2-len".into());
        }
        let ntime = u32::from_str_radix(ntime_hex, 16).map_err(|_| "bad-ntime")?;
        let nonce = u32::from_str_radix(nonce_hex, 16).map_err(|_| "bad-nonce")?;
        // Hors de ces heures, le bloc exigerait une autre difficulté : le nœud le refuserait.
        if job.template.maxtime != u32::MAX
            && (!(job.template.mintime..=job.template.maxtime).contains(&ntime)
                || ntime > crate::consensus::now().saturating_add(params::ASERT_MAX_FUTURE))
        {
            self.accounting.lock().unwrap().record_rejected(&miner);
            return Err("time-out-of-range".into());
        }
        let mut cb_raw = Vec::with_capacity(job.coinb1.len() + 8 + job.coinb2.len());
        cb_raw.extend_from_slice(&job.coinb1);
        cb_raw.extend_from_slice(&session_job.extranonce1);
        cb_raw.extend_from_slice(&extranonce2);
        cb_raw.extend_from_slice(&job.coinb2);
        let mut cb_tx = Transaction::from_bytes(&cb_raw).map_err(|e| format!("cb parse: {e}"))?;
        if job
            .template
            .transactions
            .iter()
            .any(|t| !t.tx.witnesses.is_empty())
        {
            cb_tx.witnesses = vec![vec![vec![0u8; 32]]];
        }
        let mut txs = Vec::with_capacity(1 + job.template.transactions.len());
        txs.push(cb_tx);
        for t in &job.template.transactions {
            txs.push(t.tx.clone());
        }
        let (mr, _) = merkle_root(txs.iter().map(|t| t.txid()).collect());
        let header = BlockHeader {
            version,
            prev_block: job.template.previousblockhash,
            merkle_root: mr,
            time: ntime,
            bits: job.template.bits,
            nonce,
        };
        let mut pow_be = pow_hash(&header);
        pow_be.reverse();
        if pow_be > share_target(job.share_difficulty) && pow_be > job.template.target {
            self.accounting.lock().unwrap().record_rejected(&miner);
            return Err("low-difficulty-share".into());
        }
        let session = self.sessions.get_mut(&session_id);
        if !session.is_some_and(|s| s.shares.insert(pow_be)) {
            self.accounting.lock().unwrap().record_rejected(&miner);
            return Err("duplicate-share".into());
        }
        self.accounting
            .lock()
            .unwrap()
            .record_accepted(&miner, job.share_difficulty);

        // VARDIFF individuel : fenêtre de 8 parts, cible moyenne de 15 secondes.
        let mut vardiff_change = None;
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.active = Instant::now();
            session.window_shares += 1;
            let elapsed = session.window_started.elapsed().as_secs_f64();
            if session.window_shares >= 8 && elapsed >= 15.0 {
                let avg = elapsed / session.window_shares as f64;
                let next =
                    vardiff_next_difficulty(session.difficulty, avg, self.cfg.min_difficulty);
                if (next / session.difficulty - 1.0).abs() >= 0.05 {
                    session.difficulty = next;
                    vardiff_change = Some(next);
                }
                session.window_shares = 0;
                session.window_started = Instant::now();
            }
        }
        if let Some(diff) = vardiff_change {
            if let Some(session) = self.sessions.get(&session_id) {
                let _ = send_json(
                    &session.writer,
                    &json!({"id": null, "method": "mining.set_difficulty", "params": [diff]}),
                );
            }
            if let Some(tpl) = self.current_template.clone() {
                self.install_session_job(session_id, tpl, false);
                self.send_current_job(session_id, false);
            }
        }

        if pow_be <= job.template.target {
            let block = Block { header, txs };
            match self.source.submit_block(&block) {
                Ok(()) => {
                    eprintln!(
                        "BLOC SOLO trouvé par {miner} à la hauteur {} : {}",
                        job.template.height,
                        crate::header::internal_to_hex(&block.header.hash())
                    );
                    // La récompense est déjà dans la coinbase vers le script de CE mineur.
                    self.accounting.lock().unwrap().record_block(
                        &miner,
                        job.template.height,
                        block.header.hash(),
                        block.txs[0].outputs[0].value,
                    );
                    // Nouvelle pointe : jobs « clean » pour tous, sans attendre le sondage.
                    if let Err(e) = self.refresh_job() {
                        eprintln!("rafraîchissement après bloc impossible : {e}");
                    }
                    Ok(true)
                }
                Err(e) => {
                    eprintln!("bloc trouvé mais submitblock a échoué : {e}");
                    Ok(false)
                }
            }
        } else {
            Ok(false)
        }
    }

    /// API historique conservée : résout la session à partir du worker et de son extranonce.
    pub fn submit_share(
        &mut self,
        miner: &str,
        job_id: &str,
        extranonce1: &[u8; 4],
        extranonce2_hex: &str,
        ntime_hex: &str,
        nonce_hex: &str,
    ) -> Result<bool, String> {
        let session_id = self
            .sessions
            .iter()
            .find_map(|(id, session)| {
                (session.worker_name == miner && &session.extranonce1 == extranonce1).then_some(*id)
            })
            .ok_or_else(|| "unauthorized-session".to_string())?;
        self.submit_session_share(
            session_id,
            job_id,
            extranonce2_hex,
            ntime_hex,
            nonce_hex,
            None,
        )
    }
}

/// Point de départ des extranonces : au hasard, sinon deux serveurs payant la même adresse
/// donneraient le même travail à leurs mineurs.
pub(crate) fn random_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    RandomState::new().build_hasher().finish() as u32
}

/// Masque de version accordé pour `mining.configure` (BIP310) : celui du mineur,
/// limité aux bits BIP320 (`0x1fffe000`). Sans masque, BIP310 laisse le serveur
/// choisir : on accorde tous ces bits.
fn negotiate_version_mask(options: &Value) -> u32 {
    let requested = options["version-rolling.mask"]
        .as_str()
        .and_then(|m| u32::from_str_radix(m, 16).ok())
        .unwrap_or(u32::MAX);
    requested & params::VERSION_ROLLING_MASK
}

/// Met le message dans la file du mineur, sans attendre. File pleine : il ne lit plus, il est coupé.
pub(crate) fn send_json(w: &SharedWriter, v: &Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    w.queue.try_send(line.into_bytes()).map_err(|_| {
        let _ = w.stream.shutdown(Shutdown::Both);
        std::io::ErrorKind::BrokenPipe.into()
    })
}

/// Connexions ouvertes par machine ; chaque place est rendue quand son `Slot` disparaît.
#[derive(Clone, Default)]
pub(crate) struct Slots(Arc<Mutex<HashMap<IpAddr, usize>>>);

pub(crate) struct Slot(Slots, IpAddr);

impl Slots {
    pub(crate) fn take(&self, ip: IpAddr, max_here: usize) -> Option<Slot> {
        let mut open = self.0.lock().unwrap();
        let here = open.get(&ip).copied().unwrap_or(0);
        if here >= max_here || open.values().sum::<usize>() >= MAX_CLIENTS {
            return None;
        }
        open.insert(ip, here + 1);
        Some(Slot(self.clone(), ip))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.0 .0.lock().unwrap();
        match open.get_mut(&self.1) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                open.remove(&self.1);
            }
        }
    }
}

/// Ouvre les portes de minage et lance leurs fils, dont celui qui surveille la source de templates.
/// Erreur si un port est déjà pris.
pub fn start_stratum(state: Arc<Mutex<PoolState>>) -> std::io::Result<()> {
    let (addr, relay) = {
        let st = state.lock().unwrap();
        (st.cfg.listen_addr.clone(), st.cfg.relay_addr.clone())
    };
    let listener = TcpListener::bind(&addr)?;
    let relay = relay.map(TcpListener::bind).transpose()?;
    eprintln!("stratum SOLO à l'écoute sur {addr}");
    let st = Arc::clone(&state);
    std::thread::spawn(move || {
        let mut last_err = String::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let res = st.lock().unwrap().poll_job(Duration::from_secs(30));
            match res {
                Ok(Some((job, clean))) => {
                    last_err.clear();
                    if clean {
                        eprintln!("nouveau template hauteur {}", job.template.height);
                    }
                    st.lock().unwrap().broadcast_job(&job, clean);
                }
                Ok(None) => last_err.clear(),
                Err(e) => {
                    if e != last_err {
                        eprintln!("source de templates indisponible : {e}");
                        last_err = e;
                    }
                }
            }
        }
    });
    if let Some(public) = relay {
        eprintln!("mineurs du relais attendus sur {}", public.local_addr()?);
        let state = Arc::clone(&state);
        std::thread::spawn(move || accept_clients(public, state, true));
    }
    std::thread::spawn(move || accept_clients(listener, state, false));
    Ok(())
}

/// Par où un mineur est entré. Hors de la maison, il a des limites plus strictes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Door {
    Home,
    Relay,
    /// Directement d'Internet.
    Internet,
}

/// Places d'une porte d'écoute.
#[derive(Default)]
struct Places {
    each: Slots,
    /// Visiteurs d'Internet comptés ensemble, pour laisser des places à la maison.
    strangers: Slots,
}

impl Places {
    /// `Err(true)` : la part des visiteurs est pleine, un inactif peut laisser sa place. Celui qui
    /// dépasse sa propre limite ne fait couper personne.
    fn take(&self, ip: IpAddr, door: Door) -> Result<(Slot, Option<Slot>), bool> {
        let shared = match door {
            Door::Internet => {
                let all = Ipv4Addr::UNSPECIFIED.into();
                Some(self.strangers.take(all, MAX_RELAYED).ok_or(true)?)
            }
            _ => None,
        };
        let max_here = match door {
            Door::Relay => MAX_RELAYED,
            _ => MAX_CLIENTS_PER_IP,
        };
        let slot = self.each.take(ip, max_here).ok_or(door == Door::Relay)?;
        Ok((slot, shared))
    }
}

/// Venu d'Internet, sans relais.
fn is_stranger(ip: &IpAddr) -> bool {
    !crate::addrbook::is_home(ip)
}

fn accept_clients(listener: TcpListener, state: Arc<Mutex<PoolState>>, relayed: bool) {
    let places = Places::default();
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let Ok(peer) = stream.peer_addr() else {
            continue;
        };
        let ip = peer.ip().to_canonical();
        let door = match relayed {
            true => Door::Relay,
            false if is_stranger(&ip) => Door::Internet,
            false => Door::Home,
        };
        // Refusé : la connexion est fermée tout de suite.
        let slots = match places.take(ip, door) {
            Ok(slots) => slots,
            Err(full) => {
                // La place rendue servira au suivant : un mineur réessaie de lui-même.
                if full {
                    state.lock().unwrap().cut_idle(door);
                }
                continue;
            }
        };
        let state = Arc::clone(&state);
        // Plus de fil disponible : cette connexion est fermée, les autres continuent.
        let _ = std::thread::Builder::new().spawn(move || {
            let _slots = slots;
            let Ok(writer) = stream.try_clone().and_then(Outbox::start) else {
                return;
            };
            let _ = handle_stratum_client(stream, Arc::clone(&writer), &state, door);
            // Le fil d'envoi s'arrête aussitôt, sans finir sa file.
            let _ = writer.stream.shutdown(Shutdown::Both);
            // Quelle que soit la raison de l'arrêt, plus aucun travail pour ce mineur.
            state.lock().unwrap().remove_sessions(&writer);
        });
    }
}

fn handle_stratum_client(
    stream: TcpStream,
    writer: SharedWriter,
    state: &Arc<Mutex<PoolState>>,
    door: Door,
) -> std::io::Result<()> {
    let strict = door != Door::Home;
    stream.set_nodelay(true).ok();
    let login_before = Instant::now() + if strict { RELAYED_LOGIN } else { LOGIN_TIMEOUT };
    let mut bad_shares = 0;
    let connected = Instant::now();
    let (mut period, mut messages) = (connected, 0);
    let mut reader = BufReader::new(stream);
    // Extranonce unique dès subscribe : Stratum exige sa valeur dans la réponse subscribe.
    let mut connection_extranonce1 = state.lock().unwrap().alloc_extranonce1();
    let mut worker_name: Option<String> = None;
    let mut session_id: Option<u64> = None;
    let mut subscribed = false;
    // mining.configure arrive en général avant authorize : garder le masque négocié.
    let mut version_mask: u32 = 0;
    loop {
        let deadline = session_id.is_none().then_some(login_before);
        let Some(line) = read_line_before(&mut reader, deadline)? else {
            break;
        };
        if period.elapsed() >= MESSAGE_PERIOD {
            (period, messages) = (Instant::now(), 0);
        }
        messages += 1;
        if strict && messages > MAX_MESSAGES {
            break;
        }
        let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req["method"].as_str().unwrap_or("");
        let params = &req["params"];
        match method {
            "mining.subscribe" => {
                // La porte commune a déjà répondu au mineur : elle redonne ici la valeur annoncée.
                let told = params[1]
                    .as_str()
                    .filter(|t| strict && !subscribed && t.len() == 8);
                if let Some(told) = told.and_then(|t| u32::from_str_radix(t, 16).ok()) {
                    connection_extranonce1 = told.to_be_bytes();
                }
                subscribed = true;
                let en1 = connection_extranonce1;
                send_json(
                    &writer,
                    &json!({"id": id, "result": [[ ["mining.set_difficulty", "1"], ["mining.notify", "1"] ], to_hex(&en1), 4], "error": null}),
                )?;
                if let Some(sid) = session_id {
                    let st = state.lock().unwrap();
                    if let Some(sess) = st.sessions.get(&sid) {
                        send_json(
                            &writer,
                            &json!({"id": null, "method": "mining.set_difficulty", "params": [sess.difficulty]}),
                        )?;
                    }
                    st.send_current_job(sid, true);
                }
            }
            "mining.authorize" => {
                let username = params[0].as_str().unwrap_or("");
                let password = params[1].as_str().unwrap_or("");
                let auth = authorize_payout(username, password);
                match auth {
                    Ok(script) => {
                        let sid = {
                            let mut st = state.lock().unwrap();
                            // S'identifier de nouveau ne rajeunit pas un mineur sans part, et
                            // ses parts déjà comptées le restent (même extranonce, même travail).
                            let old = session_id.and_then(|old| st.sessions.remove(&old));
                            let (active, shares) = match old {
                                Some(s) => {
                                    st.accounting.lock().unwrap().left(&s.worker_name);
                                    (s.active, s.shares)
                                }
                                None => (connected, HashSet::new()),
                            };
                            st.remove_sessions(&writer);
                            let (w, name) = (Arc::clone(&writer), username.to_string());
                            let sid = st.add_session(w, name, script, connection_extranonce1);
                            st.set_version_mask(sid, version_mask);
                            let session = st.sessions.get_mut(&sid).unwrap();
                            (session.door, session.active) = (door, active);
                            session.shares = shares;
                            sid
                        };
                        session_id = Some(sid);
                        worker_name = Some(username.to_string());
                        send_json(&writer, &json!({"id": id, "result": true, "error": null}))?;
                        if subscribed {
                            send_json(
                                &writer,
                                &json!({"id": null, "method": "mining.set_difficulty", "params": [state.lock().unwrap().sessions[&sid].difficulty]}),
                            )?;
                            let st = state.lock().unwrap();
                            st.send_current_job(sid, true);
                        }
                    }
                    Err(e) => send_json(
                        &writer,
                        &json!({"id": id, "result": false, "error": [24, crate::lang::tr(e), null]}),
                    )?,
                }
            }
            "mining.configure" => {
                let mut res = serde_json::Map::new();
                if let Some(list) = params[0].as_array() {
                    for ext in list.iter().filter_map(|e| e.as_str()) {
                        if ext == "version-rolling" {
                            version_mask = negotiate_version_mask(&params[1]);
                            if let Some(sid) = session_id {
                                state.lock().unwrap().set_version_mask(sid, version_mask);
                            }
                            res.insert(ext.to_string(), json!(version_mask != 0));
                            if version_mask != 0 {
                                res.insert(
                                    "version-rolling.mask".into(),
                                    json!(format!("{version_mask:08x}")),
                                );
                            }
                        } else {
                            res.insert(ext.to_string(), json!(false));
                        }
                    }
                }
                send_json(
                    &writer,
                    &json!({"id": id, "result": Value::Object(res), "error": null}),
                )?;
            }
            "mining.suggest_difficulty" => {
                send_json(&writer, &json!({"id": id, "result": true, "error": null}))?
            }
            "mining.extranonce.subscribe" => {
                send_json(&writer, &json!({"id": id, "result": false, "error": null}))?
            }
            "mining.submit" => {
                let user = params[0].as_str().unwrap_or("");
                let sid = session_id;
                let result = if worker_name.as_deref() != Some(user) {
                    Err("unauthorized-worker".to_string())
                } else if let Some(sid) = sid {
                    state.lock().unwrap().submit_session_share(
                        sid,
                        params[1].as_str().unwrap_or(""),
                        params[2].as_str().unwrap_or(""),
                        params[3].as_str().unwrap_or(""),
                        params[4].as_str().unwrap_or(""),
                        params[5].as_str(),
                    )
                } else {
                    Err("unauthorized".into())
                };
                match &result {
                    Ok(_) => bad_shares = 0,
                    // Travail périmé : retard normal.
                    Err(e) if e == "stale" => {}
                    Err(_) => bad_shares += 1,
                }
                if strict && bad_shares > MAX_BAD_SHARES {
                    break;
                }
                let resp = match result {
                    Ok(_) => json!({"id": id, "result": true, "error": null}),
                    Err(e) => {
                        let code = match e.as_str() {
                            "stale" => STALE_SHARE_CODE,
                            "duplicate-share" => DUPLICATE_SHARE_CODE,
                            _ => 20,
                        };
                        json!({"id": id, "result": false, "error": [code, crate::lang::tr(e), null]})
                    }
                };
                send_json(&writer, &resp)?;
            }
            _ => send_json(
                &writer,
                &json!({"id": id, "result": null, "error": [-3, "unknown method", null]}),
            )?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::compact_to_target;

    struct MockSource {
        tpl: BlockTemplate,
        submitted: Vec<Block>,
    }

    impl TemplateSource for MockSource {
        fn get_block_template(&mut self) -> Result<BlockTemplate, String> {
            Ok(self.tpl.clone())
        }

        fn submit_block(&mut self, block: &Block) -> Result<(), String> {
            self.submitted.push(block.clone());
            Ok(())
        }
    }

    #[test]
    fn vardiff_moves_difficulty_in_the_correct_direction() {
        let current = 100.0;

        // Parts trop lentes : la difficulté diminue.
        assert_eq!(vardiff_next_difficulty(current, 30.0, 1.0), 50.0);

        // Parts trop rapides : la difficulté augmente.
        assert_eq!(vardiff_next_difficulty(current, 7.5, 1.0), 200.0);

        // À la cible : la difficulté reste stable.
        assert_eq!(vardiff_next_difficulty(current, 15.0, 1.0), 100.0);
    }

    fn test_cfg(share_difficulty: f64, min_difficulty: f64) -> PoolConfig {
        PoolConfig {
            listen_addr: "127.0.0.1:0".into(),
            relay_addr: None,
            payout_script: vec![],
            fee_script: None,
            share_difficulty,
            min_difficulty,
            pool_tag: b"/monnaie/".to_vec(),
        }
    }

    fn test_tpl(prev: u8) -> BlockTemplate {
        BlockTemplate {
            version: 0x2000_0000,
            previousblockhash: [prev; 32],
            height: 10,
            curtime: 1_700_000_000,
            mintime: 1_699_999_000,
            maxtime: u32::MAX,
            bits: 0x207f_ffff,
            target: compact_to_target(0x207f_ffff).unwrap(),
            coinbasevalue: 50 * crate::params::COIN,
            default_witness_commitment: None,
            transactions: vec![],
        }
    }

    #[test]
    fn rescue_step_sends_a_new_job_and_shares_stay_in_their_window() {
        use std::sync::atomic::{AtomicU32, Ordering};
        struct Stepped(Arc<AtomicU32>, Arc<AtomicU32>);
        impl TemplateSource for Stepped {
            fn get_block_template(&mut self) -> Result<BlockTemplate, String> {
                let mut tpl = test_tpl(1);
                tpl.bits = self.0.load(Ordering::SeqCst);
                tpl.target = compact_to_target(tpl.bits).unwrap();
                tpl.maxtime = tpl.curtime + self.1.load(Ordering::SeqCst);
                Ok(tpl)
            }
            fn submit_block(&mut self, _: &Block) -> Result<(), String> {
                Ok(())
            }
        }
        let bits = Arc::new(AtomicU32::new(0x1f00_ffff));
        let window = Arc::new(AtomicU32::new(5));
        let mut pool = PoolState::new(
            test_cfg(1e-9, 1e-9),
            Box::new(Stepped(Arc::clone(&bits), Arc::clone(&window))),
        );
        pool.refresh_job().unwrap();
        let hour = Duration::from_secs(3600);
        assert!(pool.poll_job(hour).unwrap().is_none());
        bits.store(0x1f01_fffe, Ordering::SeqCst);
        let (job, clean) = pool.poll_job(hour).unwrap().expect("nouveau palier");
        assert!(clean);
        assert_eq!(job.template.bits, 0x1f01_fffe);
        // Cible déjà à la limite : mêmes bits, mais une nouvelle plage d'heures.
        window.store(10, Ordering::SeqCst);
        assert!(pool.poll_job(hour).unwrap().is_some());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let writer = Outbox::start(listener.accept().unwrap().0).unwrap();
        let sid = pool.add_session(writer, "a.w".into(), vec![0x51], [0, 0, 0, 1]);
        let id = pool.sessions[&sid].jobs.keys().next().unwrap().clone();
        let t = test_tpl(1);
        for (time, ok) in [
            (t.mintime - 1, false),
            (t.mintime, true),
            (t.curtime + 10, true),
            (t.curtime + 11, false),
        ] {
            let time = format!("{time:08x}");
            let r = pool.submit_session_share(sid, &id, "00000007", &time, "00000000", None);
            assert_eq!(r == Err("time-out-of-range".into()), !ok, "{time} {r:?}");
        }
    }

    #[test]
    fn share_difficulty_never_above_block_difficulty() {
        // Difficulté réseau 1 (premiers blocs d'un gros mineur, ou --diff trop haut) :
        // le Bitaxe ne doit jamais filtrer une solution de bloc sous sa difficulté de part.
        let mut tpl = test_tpl(1);
        tpl.bits = 0x1d00_ffff;
        tpl.target = compact_to_target(0x1d00_ffff).unwrap();
        assert_eq!(network_difficulty(tpl.bits), 1.0);
        let mut pool = PoolState::new(
            test_cfg(1000.0, DEFAULT_MIN_DIFFICULTY),
            Box::new(MockSource {
                tpl,
                submitted: vec![],
            }),
        );
        pool.refresh_job().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let sid = pool.add_session(
            Outbox::start(server).unwrap(),
            "a.w".into(),
            vec![0x51],
            [0, 0, 0, 1],
        );
        let job = pool.sessions[&sid].jobs.values().next().unwrap();
        assert_eq!(job.job.share_difficulty, 1.0);
        pool.send_current_job(sid, true);
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut lines = std::io::BufReader::new(client).lines();
        let first: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(first["method"], "mining.set_difficulty");
        assert_eq!(first["params"][0], 1.0);
        let second: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(second["method"], "mining.notify");
    }

    #[test]
    fn authorize_ignores_password() {
        let addr = crate::address::p2wpkh_address(&[3u8; 20]);
        let user = format!("{addr}.bitaxe");
        let script = crate::address::p2wpkh_script(&[3u8; 20]);
        // ESP-Miner : « x », vide, ou « d=1000 » pour demander une difficulté.
        for pass in ["x", "", "d=1000"] {
            assert_eq!(authorize_payout(&user, pass), Ok(script.clone()));
        }
        assert!(authorize_payout(&addr, "x").is_err());
        assert!(authorize_payout("pas-une-adresse.w", "x").is_err());
    }

    #[test]
    fn two_servers_do_not_give_the_same_work() {
        let first = |_| server().1.lock().unwrap().alloc_extranonce1();
        let seen: std::collections::HashSet<_> = (0..4).map(first).collect();
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn share_difficulty_floor() {
        assert_eq!(DEFAULT_MIN_DIFFICULTY, 256.0);
        let mut pool = PoolState::new(
            test_cfg(1.0, DEFAULT_MIN_DIFFICULTY),
            Box::new(MockSource {
                tpl: test_tpl(1),
                submitted: vec![],
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let sid = pool.add_session(
            Outbox::start(server).unwrap(),
            "a.w".into(),
            vec![0x51],
            [0, 0, 0, 1],
        );
        assert_eq!(pool.sessions[&sid].difficulty, 256.0);
        // Parts très lentes, de façon répétée : jamais sous le plancher.
        let mut d = 1024.0;
        for _ in 0..20 {
            d = vardiff_next_difficulty(d, 3600.0, 256.0);
        }
        assert_eq!(d, 256.0);
        // Parts très rapides puis très lentes.
        let d = vardiff_next_difficulty(256.0, 0.001, 256.0);
        assert_eq!(d, 512.0);
        assert_eq!(vardiff_next_difficulty(d, 3600.0, 256.0), 256.0);
        // Plancher abaissé (tests de bout en bout seulement).
        let pool = PoolState::new(
            test_cfg(0.00001, 0.00001),
            Box::new(MockSource {
                tpl: test_tpl(1),
                submitted: vec![],
            }),
        );
        assert_eq!(pool.session_start_difficulty(), 0.00001);
    }

    #[test]
    fn share_target_small_difficulties() {
        let diff1 = U256::from_compact(0x1d00_ffff);
        assert_eq!(U256::from_be_bytes(share_target(1.0)), diff1);
        assert_eq!(
            U256::from_be_bytes(share_target(0.00001)),
            diff1.mul_u64(100_000)
        );
        assert_eq!(U256::from_be_bytes(share_target(0.5)), diff1.mul_u64(2));
        assert!(U256::from_be_bytes(share_target(256.0)) < diff1.div_u64(255));
        assert_eq!(share_target(1e-12), [0xff; 32]);
    }

    #[test]
    fn stale_share_rejected() {
        use std::io::{BufRead, BufReader};
        let mut pool = PoolState::new(
            test_cfg(0.0, 0.0),
            Box::new(MockSource {
                tpl: test_tpl(0x22),
                submitted: vec![],
            }),
        );
        pool.current_template = Some(test_tpl(0x22).into());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let en1 = [0, 0, 0, 9];
        let sid = pool.add_session(
            Outbox::start(server).unwrap(),
            "m.w".into(),
            vec![0x51],
            en1,
        );
        let job = pool.sessions[&sid]
            .jobs
            .values()
            .next()
            .unwrap()
            .clone()
            .job;
        let mut cb = job.coinb1.clone();
        cb.extend_from_slice(&en1);
        cb.extend_from_slice(&[0, 0, 0, 7]);
        cb.extend_from_slice(&job.coinb2);
        let merkle = Transaction::from_bytes(&cb).unwrap().txid();
        let target = share_target(job.share_difficulty);
        let nonce = (0u32..)
            .find(|&nonce| {
                let mut h = pow_hash(&BlockHeader {
                    version: 0x2000_0000,
                    prev_block: job.template.previousblockhash,
                    merkle_root: merkle,
                    time: job.template.curtime,
                    bits: job.template.bits,
                    nonce,
                });
                h.reverse();
                h <= target
            })
            .unwrap();
        let submit = |pool: &mut PoolState| {
            pool.submit_session_share(
                sid,
                &job.job_id,
                "00000007",
                &format!("{:08x}", job.template.curtime),
                &format!("{nonce:08x}"),
                None,
            )
        };
        let first = submit(&mut pool);
        assert!(first.is_ok(), "{first:?}");
        // Ce bloc a fait avancer la pointe et effacé les jobs : la même part est périmée.
        assert_eq!(submit(&mut pool), Err("stale".into()));
        // La pointe avance encore (bloc venu d'ailleurs) alors que le job courant reste
        // connu : une part dessus est périmée aussi.
        let j2 = pool.sessions[&sid]
            .jobs
            .values()
            .next()
            .unwrap()
            .clone()
            .job;
        pool.current_template = Some(test_tpl(0x33).into());
        assert_eq!(
            pool.submit_session_share(sid, &j2.job_id, "00000007", "6553f100", "00000000", None),
            Err("stale".into())
        );
        assert_eq!(STALE_SHARE_CODE, 21);
        // Un nouveau job « clean » est envoyé à la session.
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut last_clean = None;
        for line in BufReader::new(client).lines() {
            let Ok(line) = line else { break };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["method"] == "mining.notify" {
                last_clean = Some((v["params"][1].clone(), v["params"][8].clone()));
                if v["params"][8] == true {
                    break;
                }
            }
        }
        let (_, clean) = last_clean.expect("aucun mining.notify reçu");
        assert_eq!(clean, true);
    }

    /// Source dont la pointe devient le dernier bloc soumis.
    struct ChainSource(BlockTemplate);
    impl TemplateSource for ChainSource {
        fn get_block_template(&mut self) -> Result<BlockTemplate, String> {
            Ok(self.0.clone())
        }
        fn submit_block(&mut self, block: &Block) -> Result<(), String> {
            self.0.previousblockhash = block.header.hash();
            self.0.height += 1;
            Ok(())
        }
    }

    #[test]
    fn found_block_refreshes_jobs_at_once() {
        let mut pool = PoolState::new(test_cfg(0.0, 0.0), Box::new(ChainSource(test_tpl(0x22))));
        pool.current_template = Some(test_tpl(0x22).into());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let en1 = [0, 0, 0, 3];
        let sid = pool.add_session(
            Outbox::start(server).unwrap(),
            "m.w".into(),
            vec![0x51],
            en1,
        );
        let job = pool.sessions[&sid]
            .jobs
            .values()
            .next()
            .unwrap()
            .clone()
            .job;
        let mut cb = job.coinb1.clone();
        cb.extend_from_slice(&en1);
        cb.extend_from_slice(&[0, 0, 0, 1]);
        cb.extend_from_slice(&job.coinb2);
        let merkle = Transaction::from_bytes(&cb).unwrap().txid();
        let mut header = BlockHeader {
            version: 0x2000_0000,
            prev_block: job.template.previousblockhash,
            merkle_root: merkle,
            time: job.template.curtime,
            bits: job.template.bits,
            nonce: 0,
        };
        let target = share_target(job.share_difficulty);
        while {
            let mut h = pow_hash(&header);
            h.reverse();
            h > target || !header.check_pow()
        } {
            header.nonce += 1;
        }
        let found = pool.submit_session_share(
            sid,
            &job.job_id,
            "00000001",
            &format!("{:08x}", header.time),
            &format!("{:08x}", header.nonce),
            None,
        );
        assert_eq!(found, Ok(true));
        // Sans attendre le sondage de 2 s : la pointe et les jobs suivent le nouveau bloc.
        let tip = header.hash();
        assert_eq!(
            pool.current_template.as_ref().unwrap().previousblockhash,
            tip
        );
        assert!(pool.sessions[&sid]
            .jobs
            .values()
            .all(|j| j.job.template.previousblockhash == tip));
    }

    /// Serveur sur un port libre ; rend son adresse.
    fn server() -> (std::net::SocketAddr, Arc<Mutex<PoolState>>) {
        server_with(false)
    }

    fn server_with(relayed: bool) -> (std::net::SocketAddr, Arc<Mutex<PoolState>>) {
        let source = MockSource {
            tpl: test_tpl(0x22),
            submitted: vec![],
        };
        let mut pool = PoolState::new(test_cfg(1e-9, 1e-9), Box::new(source));
        pool.current_template = Some(test_tpl(0x22).into());
        let state = Arc::new(Mutex::new(pool));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::clone(&state);
        std::thread::spawn(move || accept_clients(listener, shared, relayed));
        (addr, state)
    }

    fn login(addr: std::net::SocketAddr) -> BufReader<TcpStream> {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let user = format!("{}.essai", crate::address::p2wpkh_address(&[7; 20]));
        for (id, method, params) in [
            (1, "mining.subscribe", json!([])),
            (2, "mining.authorize", json!([user, "x"])),
        ] {
            // Le serveur a pu refuser la connexion : cela se voit à la lecture.
            let _ = writeln!(
                c,
                "{}",
                json!({"id": id, "method": method, "params": params})
            );
        }
        BufReader::new(c)
    }

    /// Lit jusqu'au message qui convient ; `None` si la connexion se ferme.
    fn read_until(c: &mut BufReader<TcpStream>, ok: impl Fn(&Value) -> bool) -> Option<Value> {
        loop {
            let mut line = String::new();
            if c.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let v: Value = serde_json::from_str(&line).unwrap();
            if ok(&v) {
                return Some(v);
            }
        }
    }

    fn eventually(what: &str, ok: impl Fn() -> bool) {
        for _ in 0..500 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("jamais vu : {what}");
    }

    #[test]
    fn same_share_counts_once() {
        let (addr, state) = server();
        let user = format!("{}.essai", crate::address::p2wpkh_address(&[7; 20]));
        let blocks = || {
            state
                .lock()
                .unwrap()
                .accounting
                .lock()
                .unwrap()
                .blocks_found
                .len()
        };
        // Toute part est assez bonne ici, mais une sur deux fait un bloc : on en cherche une autre.
        let again = (0..40).find_map(|_| {
            let mut c = login(addr);
            let job = read_until(&mut c, |v| v["method"] == "mining.notify").unwrap();
            let job = &job["params"];
            let share = json!([user, job[0], "00000007", job[7], "00000001"]);
            let mut submit = || {
                let msg = json!({"id": 9, "method": "mining.submit", "params": share});
                writeln!(c.get_mut(), "{msg}").unwrap();
                read_until(&mut c, |v| v["id"] == 9).unwrap()
            };
            let before = blocks();
            let ok = submit()["result"] == true;
            (ok && blocks() == before).then(submit)
        });
        let again = again.expect("une part acceptée");
        assert_eq!(again["result"], false);
        assert_eq!(again["error"][0], DUPLICATE_SHARE_CODE);
    }

    #[test]
    fn silent_endless_or_too_many_clients_are_cut() {
        let (addr, state) = server();
        // Ligne sans fin.
        let mut c = login(addr);
        read_until(&mut c, |v| v["method"] == "mining.notify").unwrap();
        c.get_mut().write_all(&vec![b'a'; 64 * 1024]).unwrap();
        assert!(read_until(&mut c, |_| false).is_none());
        eventually("session retirée", || {
            state.lock().unwrap().sessions.is_empty()
        });
        // Jamais identifié : coupé. Identifié mais silencieux : gardé.
        let mut quiet = login(addr);
        read_until(&mut quiet, |v| v["method"] == "mining.notify").unwrap();
        let start = Instant::now();
        let mut c = BufReader::new(TcpStream::connect(addr).unwrap());
        assert!(read_until(&mut c, |_| true).is_none());
        assert!(start.elapsed() >= LOGIN_TIMEOUT);
        std::thread::sleep(LOGIN_TIMEOUT);
        assert_eq!(state.lock().unwrap().sessions.len(), 1);
        // Au compte-gouttes : coupé quand même, à l'heure.
        let start = Instant::now();
        let mut drip = TcpStream::connect(addr).unwrap();
        while drip.write_all(b" ").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
            assert!(start.elapsed() < 4 * LOGIN_TIMEOUT, "toujours là");
        }
        // Une machine ne prend pas toutes les places, et les rend en partant.
        let mut all: Vec<_> = (1..MAX_CLIENTS_PER_IP).map(|_| login(addr)).collect();
        for c in &mut all {
            read_until(c, |v| v["method"] == "mining.notify").unwrap();
        }
        assert!(read_until(&mut login(addr), |v| v["id"] == 2).is_none());
        drop(all);
        eventually("place rendue", || {
            read_until(&mut login(addr), |v| v["id"] == 2).is_some()
        });
    }

    #[test]
    fn client_that_stops_reading_does_not_block_the_others() {
        let (addr, state) = server();
        let _deaf = login(addr);
        eventually("session", || state.lock().unwrap().sessions.len() == 1);
        let mut good = login(addr);
        read_until(&mut good, |v| v["method"] == "mining.notify").unwrap();
        // Le bon mineur lit tout, pendant que l'autre laisse ses messages s'entasser.
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&seen);
        let reader = std::thread::spawn(move || {
            read_until(&mut good, |v| {
                if v["method"] == "mining.notify" {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                v["fin"] == true
            })
        });
        let (start, mut sent) = (Instant::now(), 0);
        while state.lock().unwrap().sessions.len() > 1 {
            assert!(start.elapsed() < Duration::from_secs(60), "toujours là");
            if sent > seen.load(std::sync::atomic::Ordering::Relaxed) + 10 {
                std::thread::yield_now();
                continue;
            }
            let one = Instant::now();
            state.lock().unwrap().refresh_job().unwrap();
            assert!(one.elapsed() < WRITE_TIMEOUT / 2, "le serveur a attendu");
            sent += 1;
        }
        let st = state.lock().unwrap();
        let writer = &st.sessions.values().next().unwrap().writer;
        send_json(writer, &json!({"fin": true})).unwrap();
        assert!(reader.join().unwrap().is_some(), "le bon mineur est servi");
    }

    #[test]
    fn two_solo_sessions_have_distinct_payout_coinbases() {
        let tpl = BlockTemplate {
            version: 0x0000_0000,
            previousblockhash: [0x22; 32],
            height: 2_600_001,
            curtime: 1_700_000_000,
            mintime: 1_699_999_000,
            maxtime: u32::MAX,
            bits: 0x207f_ffff,
            target: compact_to_target(0x207f_ffff).unwrap(),
            coinbasevalue: 625_000_000,
            default_witness_commitment: None,
            transactions: vec![],
        };

        let cfg = PoolConfig {
            listen_addr: "127.0.0.1:0".into(),
            relay_addr: None,
            payout_script: vec![],
            fee_script: None,
            share_difficulty: 1.0,
            min_difficulty: 0.0,
            pool_tag: b"/monnaie/".to_vec(),
        };

        let source = Box::new(MockSource {
            tpl: tpl.clone(),
            submitted: vec![],
        });
        let mut pool = PoolState::new(cfg, source);
        pool.current_template = Some(tpl.into());

        let make_writer = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, _) = listener.accept().unwrap();
            (Outbox::start(server).unwrap(), client)
        };

        let (writer1, _client1) = make_writer();
        let (writer2, _client2) = make_writer();

        let script1 = vec![0x51];
        let script2 = vec![0x52];

        let id1 = pool.add_session(
            writer1,
            "miner1.worker1".into(),
            script1.clone(),
            [0, 0, 0, 1],
        );
        let id2 = pool.add_session(
            writer2,
            "miner2.worker1".into(),
            script2.clone(),
            [0, 0, 0, 2],
        );

        let job1 = pool.sessions[&id1]
            .jobs
            .values()
            .next()
            .unwrap()
            .job
            .clone();
        let job2 = pool.sessions[&id2]
            .jobs
            .values()
            .next()
            .unwrap()
            .job
            .clone();

        assert_ne!(job1.job_id, job2.job_id);
        assert_ne!(
            pool.sessions[&id1].extranonce1,
            pool.sessions[&id2].extranonce1
        );

        // coinb2 : sequence (4), nombre de sorties (1), montant (8),
        // longueur du script (1), puis script de paiement.
        assert_eq!(&job1.coinb2[14..15], script1.as_slice());
        assert_eq!(&job2.coinb2[14..15], script2.as_slice());

        assert_eq!(job1.template.coinbasevalue, job2.template.coinbasevalue);
        let stats = pool.accounting.lock().unwrap();
        assert!(stats.miners.values().all(|s| s.accepted_shares == 0));
        assert!(stats.blocks_found.is_empty());
    }

    #[test]
    fn bitaxe_mask_is_fully_granted() {
        let ask = |m: &str| negotiate_version_mask(&json!({ "version-rolling.mask": m }));
        assert_eq!(ask("1fffe000"), 0x1fff_e000); // ESP-Miner / Bitaxe
        assert_eq!(ask("ffffffff"), 0x1fff_e000);
        assert_eq!(ask("00000000"), 0);
        assert_eq!(ask("0000c000"), 0x0000_c000);
        assert_eq!(negotiate_version_mask(&json!({})), 0x1fff_e000);
    }

    #[test]
    fn rolled_version_shares_follow_bip310() {
        let tpl = BlockTemplate {
            version: 0x2000_0000,
            previousblockhash: [0x22; 32],
            height: 4_600_000,
            curtime: 1_700_000_000,
            mintime: 1_699_999_000,
            maxtime: u32::MAX,
            bits: 0x207f_ffff,
            target: compact_to_target(0x207f_ffff).unwrap(),
            coinbasevalue: 625_000_000,
            default_witness_commitment: None,
            transactions: vec![],
        };
        let cfg = PoolConfig {
            listen_addr: "127.0.0.1:0".into(),
            relay_addr: None,
            payout_script: vec![],
            fee_script: None,
            share_difficulty: 0.0,
            min_difficulty: 0.0,
            pool_tag: b"/monnaie/".to_vec(),
        };
        let mut pool = PoolState::new(
            cfg,
            Box::new(MockSource {
                tpl: tpl.clone(),
                submitted: vec![],
            }),
        );
        pool.current_template = Some(tpl.into());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let en1 = [0, 0, 0, 9];
        let sid = pool.add_session(
            Outbox::start(server).unwrap(),
            "m.w".into(),
            vec![0x51],
            en1,
        );
        let sj = pool.sessions[&sid].jobs.values().next().unwrap().clone();
        let job = sj.job;

        // Trouve une part pour la version roulée 0x2001a000 (bits 13 et 16), comme le ferait l'ASIC.
        let en2 = [0u8, 0, 0, 7];
        let mut cb = job.coinb1.clone();
        cb.extend_from_slice(&en1);
        cb.extend_from_slice(&en2);
        cb.extend_from_slice(&job.coinb2);
        let merkle = Transaction::from_bytes(&cb).unwrap().txid();
        let target = share_target(job.share_difficulty);
        let nonce = (0u32..)
            .find(|&nonce| {
                let header = BlockHeader {
                    version: 0x2001_a000,
                    prev_block: job.template.previousblockhash,
                    merkle_root: merkle,
                    time: job.template.curtime,
                    bits: job.template.bits,
                    nonce,
                };
                let mut h = pow_hash(&header);
                h.reverse();
                h <= target
            })
            .unwrap();
        let submit = |pool: &mut PoolState, bits: Option<&str>| {
            pool.submit_session_share(
                sid,
                &job.job_id,
                "00000007",
                &format!("{:08x}", job.template.curtime),
                &format!("{nonce:08x}"),
                bits,
            )
        };

        // Sans mining.configure, aucun bit ne peut être roulé.
        assert_eq!(
            submit(&mut pool, Some("0001a000")),
            Err("bad-version-bits".into())
        );
        pool.set_version_mask(
            sid,
            negotiate_version_mask(&json!({ "version-rolling.mask": "1fffe000" })),
        );
        // Bit 29 (fait partie des 3 bits de tête « 001 ») : hors masque, part refusée.
        assert_eq!(
            submit(&mut pool, Some("2001a000")),
            Err("bad-version-bits".into())
        );
        // La version reconstruite (0x20000000 | 0x0001a000) donne le hash trouvé : part acceptée.
        assert!(submit(&mut pool, Some("0001a000")).is_ok());
    }

    #[test]
    fn solo_fee_preserves_commitment_and_rounds_down() {
        let mut tpl = test_tpl(1);
        tpl.coinbasevalue = 10_049;
        tpl.default_witness_commitment = Some(vec![0x6a, 0x00]);
        let (mut raw, tail) = coinbase_parts(&tpl, &[0x51], b"/solo/", 8, Some(&[0x52]));
        raw.extend([0; 8]);
        raw.extend(tail);
        let tx = Transaction::from_bytes(&raw).unwrap();
        assert_eq!(tx.outputs.len(), 3);
        assert_eq!(tx.outputs[0].value, 9_849);
        assert_eq!(tx.outputs[0].script_pubkey, [0x51]);
        assert_eq!(tx.outputs[1].value, 200);
        assert_eq!(tx.outputs[1].script_pubkey, [0x52]);
        assert_eq!(tx.outputs[2].value, 0);
        assert_eq!(tx.outputs[2].script_pubkey, [0x6a, 0x00]);
    }

    #[test]
    fn solo_job_embeds_worker_payout() {
        let tpl = BlockTemplate {
            version: 0x0000_0000,
            previousblockhash: [0x22; 32],
            height: 2_600_001,
            curtime: 1_700_000_000,
            mintime: 1_699_999_000,
            maxtime: u32::MAX,
            bits: 0x207f_ffff,
            target: compact_to_target(0x207f_ffff).unwrap(),
            coinbasevalue: 625_000_000,
            default_witness_commitment: None,
            transactions: vec![],
        };
        let payout = vec![0x51];
        let job = StratumJob::from_template_for_miner(
            "session-1".into(),
            tpl,
            &payout,
            b"/monnaie/",
            0.25,
            None,
        );
        assert_eq!(job.share_difficulty, 0.25);
        // coinb2 = sequence(4), output count(1), value(8), script length(1), script...
        assert_eq!(&job.coinb2[14..15], payout.as_slice());
        assert_eq!(job.template.coinbasevalue, 625_000_000);
    }

    /// Envoie `lines` en lisant chaque réponse (le serveur coupe aussi celui qui ne lit plus),
    /// et dit s'il a coupé.
    fn is_cut(c: &mut BufReader<TcpStream>, mut lines: impl Iterator<Item = String>) -> bool {
        lines.any(|l| {
            let id = serde_json::from_str::<Value>(&l).unwrap()["id"].clone();
            c.get_mut().write_all(l.as_bytes()).is_err()
                || read_until(c, |v| v["id"] == id).is_none()
        })
    }

    fn bad_share(id: u32) -> String {
        let user = format!("{}.essai", crate::address::p2wpkh_address(&[7; 20]));
        let params = json!([user, "x", "00000000", "00000000", "00000000", "ffffffff"]);
        json!({"id": id, "method": "mining.submit", "params": params}).to_string() + "\n"
    }

    #[test]
    fn flooding_visitors_are_cut_but_not_the_house() {
        let ping = |i: u32| json!({"id": i, "method": "x", "params": []}).to_string() + "\n";
        let (addr, _s) = server_with(true);
        // Sous la limite, tout va bien ; le travail périmé seul ne coupe personne.
        assert!(!is_cut(&mut login(addr), (10..150).map(bad_share)));
        assert!(is_cut(&mut login(addr), (10..MAX_MESSAGES + 15).map(ping)));
    }

    /// La porte commune annonce la valeur au mineur avant de le confier à cette pool.
    #[test]
    fn the_common_door_chooses_the_extranonce() {
        let told = |relayed: bool, asked: &str| {
            let mut c = TcpStream::connect(server_with(relayed).0).unwrap();
            writeln!(
                c,
                "{}",
                json!({"id": 1, "method": "mining.subscribe", "params": ["porte", asked]})
            )
            .unwrap();
            let v = read_until(&mut BufReader::new(c), |v| v["id"] == 1).unwrap();
            v["result"][1].as_str().unwrap().to_string()
        };
        assert_eq!(told(true, "00a1b2c3"), "00a1b2c3");
        assert_ne!(told(true, "00a1b2"), "00a1b2");
        assert_ne!(told(false, "00a1b2c3"), "00a1b2c3");
    }

    /// Dépasser sa propre limite ne fait couper personne ; seule la part commune pleine le permet.
    #[test]
    fn only_a_full_share_may_cut_someone() {
        let places = Places::default();
        let ip = |a: u8, b: u8| IpAddr::from([203, 0, a, b]);
        let one: Vec<_> = (0..MAX_CLIENTS_PER_IP)
            .map(|_| places.take(ip(1, 1), Door::Internet).ok().unwrap())
            .collect();
        for _ in 0..500 {
            assert_eq!(places.take(ip(1, 1), Door::Internet).err(), Some(false));
        }
        let others: Vec<_> = (0..MAX_RELAYED - one.len())
            .map(|n| places.take(ip(2, n as u8), Door::Internet).ok().unwrap())
            .collect();
        assert_eq!(places.take(ip(3, 1), Door::Internet).err(), Some(true));
        // La maison garde ses places, et une place rendue sert de nouveau.
        let home: IpAddr = "192.168.1.9".parse().unwrap();
        assert!(places.take(home, Door::Home).is_ok());
        drop(others);
        assert!(places.take(ip(3, 1), Door::Internet).is_ok());
    }

    /// Une porte pleine ne coupe que ses propres inactifs.
    #[test]
    fn a_door_cuts_only_its_own_visitors() {
        let (addr, state) = server_with(true);
        let mut c = login(addr);
        assert!(read_until(&mut c, |v| v["id"] == 2).is_some());
        let Some(old) = Instant::now().checked_sub(RELAYED_IDLE) else {
            return;
        };
        let mut st = state.lock().unwrap();
        st.sessions.values_mut().for_each(|s| s.active = old);
        assert!(!st.cut_idle(Door::Internet));
        assert!(st.cut_idle(Door::Relay));
    }

    #[test]
    fn strangers_are_told_from_home() {
        for (ip, stranger) in [
            ("192.168.1.9", false),
            ("127.0.0.1", false),
            ("10.0.0.2", false),
            ("::ffff:192.168.1.9", false),
            ("203.0.113.9", true),
            ("100.64.0.1", true),
            ("2001:db9::1", true),
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert_eq!(is_stranger(&ip), stranger, "{ip}");
        }
    }

    #[test]
    fn wrong_shares_cut_a_visitor() {
        for relayed in [true, false] {
            let (addr, _s) = server_with(relayed);
            let mut c = login(addr);
            let n = read_until(&mut c, |v| v["method"] == "mining.notify").unwrap();
            let user = format!("{}.essai", crate::address::p2wpkh_address(&[7; 20]));
            let job = n["params"][0].clone();
            // Un extranonce trop court : part fausse à coup sûr.
            let p = json!([user, job, "00", "00000000", "00000000"]);
            let wrong = |i: u32| {
                json!({"id": i, "method": "mining.submit", "params": p}).to_string() + "\n"
            };
            let cut = is_cut(&mut c, (10..10 + MAX_BAD_SHARES + 1).map(wrong));
            assert_eq!(cut, relayed);
        }
    }

    #[test]
    fn a_full_relay_frees_only_idle_places() {
        let (addr, state) = server_with(true);
        let mut all: Vec<_> = (0..MAX_RELAYED).map(|_| login(addr)).collect();
        for c in &mut all {
            assert!(read_until(c, |v| v["id"] == 2).is_some());
        }
        // Tous récents : le nouveau est refusé et personne n'est coupé.
        assert!(read_until(&mut login(addr), |v| v["id"] == 2).is_none());
        assert_eq!(state.lock().unwrap().sessions.len(), MAX_RELAYED);
        let Some(old) = Instant::now().checked_sub(RELAYED_IDLE) else {
            return;
        };
        state
            .lock()
            .unwrap()
            .sessions
            .values_mut()
            .next()
            .unwrap()
            .active = old;
        assert!(read_until(&mut login(addr), |v| v["id"] == 2).is_none());
        let end = Instant::now() + Duration::from_secs(10);
        while read_until(&mut login(addr), |v| v["id"] == 2).is_none() {
            assert!(Instant::now() < end, "place jamais rendue");
        }
    }

    #[test]
    fn logging_in_again_does_not_renew_a_place() {
        let (addr, state) = server_with(true);
        let mut c = login(addr);
        assert!(read_until(&mut c, |v| v["id"] == 2).is_some());
        let seen = || {
            state
                .lock()
                .unwrap()
                .sessions
                .values()
                .next()
                .unwrap()
                .active
        };
        let before = seen();
        let user = format!("{}.autre", crate::address::p2wpkh_address(&[8; 20]));
        let again = json!({"id": 3, "method": "mining.authorize", "params": [user, "x"]});
        writeln!(c.get_mut(), "{again}").unwrap();
        assert!(read_until(&mut c, |v| v["id"] == 3).is_some());
        assert_eq!(state.lock().unwrap().sessions.len(), 1);
        assert_eq!(seen(), before);
    }

    #[test]
    fn a_share_counts_once_even_after_logging_in_again() {
        let (addr, state) = server_with(true);
        // Une simple part, jamais un bloc : un bloc donnerait un autre travail.
        let mut st = state.lock().unwrap();
        Arc::make_mut(st.current_template.as_mut().unwrap()).target = [0; 32];
        drop(st);
        let mut c = login(addr);
        let user = format!("{}.essai", crate::address::p2wpkh_address(&[7; 20]));
        let mut results = Vec::new();
        for id in [10, 20] {
            let job =
                read_until(&mut c, |v| v["method"] == "mining.notify").unwrap()["params"].clone();
            let share = json!([user, job[0], "00000000", job[7], "00000001"]);
            writeln!(
                c.get_mut(),
                "{}",
                json!({"id": id, "method": "mining.submit", "params": share})
            )
            .unwrap();
            results.push(read_until(&mut c, |v| v["id"] == id).unwrap());
            let again = json!({"id": id + 1, "method": "mining.authorize", "params": [user, "x"]});
            writeln!(c.get_mut(), "{again}").unwrap();
        }
        assert_eq!(results[0]["result"], true, "{results:?}");
        assert_eq!(results[1]["error"][0], DUPLICATE_SHARE_CODE, "{results:?}");
        let stats = state.lock().unwrap().accounting.clone();
        assert_eq!(stats.lock().unwrap().miners[&user].accepted_shares, 1);
    }

    #[test]
    fn statistics_follow_miners() {
        let mut a = PoolAccounting::default();
        assert_eq!(a.report(None)["hashrate"].to_string(), "0.0");
        a.arrived("adr.un");
        a.arrived("adr.deux");
        a.arrived("autre.un");
        for _ in 0..3 {
            a.record_accepted("adr.un", 1000.0);
        }
        let all = a.report(None);
        assert_eq!((&all["miners"], &all["workers"]), (&json!(2), &json!(3)));
        let one = a.report(Some("adr"));
        assert_eq!(one["workers"].as_array().unwrap().len(), 2);
        assert_eq!(one["workers"][1]["accepted"], 3);
        // 1 000 de difficulté toutes les 10 s pendant longtemps : la puissance estimée est juste.
        let (mut s, start) = (MinerStats::default(), Instant::now());
        for i in 0..1000 {
            s.add_share(1000.0, start + Duration::from_secs(10 * i));
        }
        let true_rate = 1000.0 * 4_294_967_296.0 / 10.0;
        let found = s.hashrate(start + Duration::from_secs(9_995));
        assert!(
            (found / true_rate - 1.0).abs() < 0.02,
            "{found} {true_rate}"
        );
        // Parti sans avoir rien trouvé : oublié.
        a.left("autre.un");
        assert_eq!(a.miners.len(), 2);
        // Plein : un absent laisse sa place, jamais un mineur connecté.
        a.left("adr.un");
        for i in 0..2 * MAX_MINERS {
            a.arrived(&format!("x{i}.w"));
        }
        assert_eq!(a.miners.len(), MAX_MINERS);
        assert!(a.miners.contains_key("adr.deux") && !a.miners.contains_key("adr.un"));
    }
}
