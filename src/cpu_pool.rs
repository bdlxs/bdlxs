//! Serveur de minage solo pour processeurs : le Stratum de Monero, que XMRig parle sans réglage
//! spécial. Chaque bloc paie en entier l'adresse de celui qui le trouve.
//!
//! Jamais deux blocs RandomX de suite : quand leur tour est fini, les mineurs sont déconnectés.
//! XMRig arrête alors le processeur et revient de lui-même ; sa connexion attend le tour suivant.

use crate::block::Block;
use crate::consensus::Algo;
use crate::header::{compact_to_target, sha256d, BlockHeader, Hash256};
use crate::mining::{
    coinbase_from_template, from_hex, to_hex, BlockTemplate, LocalNode, LocalTemplateSource,
    TemplateSource, CPU_TURN_OVER,
};
use crate::pool::{
    authorize_payout, build_merkle_branch, network_difficulty, pool_fee, random_u32,
    read_line_before, send_json, Outbox, PoolAccounting, SharedWriter, Slots,
};
use crate::randomx;
use crate::store::HeaderSink;
use crate::tx::{Transaction, TxOut};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::BufReader;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Vérifier une part prend 20 ms : peu de mineurs, et peu de parts chacun.
const MAX_MINERS: usize = 64;
const MAX_PER_IP: usize = 5;
/// Mineurs venus par un relais, tous vus à l'adresse de cette machine. Les autres gardent des places.
const MAX_RELAYED: usize = 48;
/// Sans part acceptée depuis ce délai, un mineur laisse sa place : être connecté ne suffit pas.
const IDLE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 600 });
/// Messages au plus par période ; au-delà, le mineur est coupé.
const MAX_MESSAGES: u32 = 200;
const MESSAGE_PERIOD: Duration = Duration::from_secs(10);
/// Calculs par part : au départ, et au moins.
const START_DIFFICULTY: u64 = 10_000;
const MIN_DIFFICULTY: u64 = 1_000;
/// Temps visé entre deux parts d'un mineur.
const SHARE_SECS: f64 = 20.0;
const JOBS_KEPT: usize = 4;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15);
/// XMRig attend une réponse 20 secondes : le tour suivant peut venir entre-temps.
const TURN_WAIT: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 15 });
/// Les transactions et l'heure du travail sont renouvelées à ce rythme.
const REFRESH: Duration = Duration::from_secs(30);
/// Parts refusées d'affilée avant de couper un mineur.
const MAX_BAD: u32 = 50;

pub struct CpuPoolConfig {
    pub pool_tag: Vec<u8>,
    pub listen_addr: String,
    /// Reçoit la commission, comme pour la pool SHA-256d.
    pub fee_script: Option<Vec<u8>>,
}

/// Ce que tous les mineurs partagent pour un bloc.
struct Work {
    template: BlockTemplate,
    seed: Hash256,
    branch: Vec<Hash256>,
    since: Instant,
}

struct Job {
    id: String,
    work: Arc<Work>,
    coinbase: Transaction,
    header: BlockHeader,
    /// Résultat à ne pas atteindre, comme XMRig le compare.
    target: u64,
    difficulty: u64,
    nonces: HashSet<u32>,
}

struct Miner {
    writer: SharedWriter,
    name: String,
    script: Vec<u8>,
    difficulty: u64,
    jobs: VecDeque<Job>,
    window: (Instant, u32),
    bad: u32,
}

struct CpuPool {
    pool_tag: Vec<u8>,
    source: LocalTemplateSource,
    work: Option<Arc<Work>>,
    miners: HashMap<u64, Miner>,
    fee_script: Option<Vec<u8>>,
    stats: Arc<Mutex<PoolAccounting>>,
    /// Pourquoi il n'y a pas de travail.
    idle: String,
    next: u32,
}

/// Réponse à une part refusée ; `cut` : et le mineur est coupé.
#[derive(Debug, PartialEq)]
struct Refused {
    why: &'static str,
    cut: bool,
}

/// Une part à vérifier, hors du verrou.
struct Claim {
    header: BlockHeader,
    seed: Hash256,
    result: Hash256,
}

/// Les 8 octets de poids fort du résultat, seuls comparés à la cible d'une part.
fn top(hash: &Hash256) -> u64 {
    u64::from_le_bytes(hash[24..].try_into().unwrap())
}

/// Cible d'une part de `difficulty` calculs. Jamais plus dure que le bloc : un bloc trouvé est
/// toujours envoyé.
fn share_target(difficulty: u64, bits: u32) -> u64 {
    let block =
        compact_to_target(bits).map_or(0, |t| u64::from_be_bytes(t[..8].try_into().unwrap()));
    (u64::MAX / difficulty.max(1)).max(block.saturating_add(1))
}

impl Job {
    fn to_json(&self) -> Value {
        json!({
            "job_id": self.id, "algo": "rx/0", "height": self.work.template.height,
            "blob": to_hex(&randomx::input(&self.header)),
            "target": to_hex(&self.target.to_le_bytes()),
            "seed_hash": to_hex(&self.work.seed),
        })
    }
}

impl CpuPool {
    fn new(node: Arc<Mutex<LocalNode>>, fee_script: Option<Vec<u8>>) -> CpuPool {
        let stats = PoolAccounting::with_fee(if fee_script.is_some() { 2 } else { 0 });
        let stats = Arc::new(Mutex::new(stats));
        node.lock().unwrap().cpu_stats = Some(Arc::clone(&stats));
        CpuPool {
            pool_tag: crate::pool_id::UNATTRIBUTED.to_vec(),
            source: LocalTemplateSource::of(node, Algo::RandomX),
            work: None,
            miners: HashMap::new(),
            fee_script,
            stats,
            idle: String::new(),
            next: random_u32(),
        }
    }

    /// Prépare le travail suivant si la chaîne a avancé ou si l'actuel est vieux. `Ok(true)` : il a
    /// changé.
    fn poll(&mut self) -> Result<bool, String> {
        let tip = self.source.node.lock().unwrap().headers.tip_hash();
        if let Some(w) = &self.work {
            let same = w.template.previousblockhash == tip;
            if same && w.since.elapsed() < REFRESH {
                return Ok(false);
            }
        }
        let found = self
            .source
            .get_block_template()
            .and_then(|t| Ok((self.source.seed(t.height)?, t)));
        match found {
            Ok((seed, template)) => {
                let branch = build_merkle_branch(template.transactions.iter().map(|t| t.txid));
                let since = Instant::now();
                self.work = Some(Arc::new(Work {
                    template,
                    seed,
                    branch,
                    since,
                }));
                let ids: Vec<u64> = self.miners.keys().copied().collect();
                for id in ids {
                    self.send_job(id);
                }
                Ok(true)
            }
            Err(e) => {
                self.work = None;
                let ids: Vec<u64> = self.miners.keys().copied().collect();
                for id in ids {
                    self.remove(id);
                }
                self.idle = e.clone();
                Err(e)
            }
        }
    }

    fn remove(&mut self, id: u64) {
        if let Some(m) = self.miners.remove(&id) {
            self.stats.lock().unwrap().left(&m.name);
            m.writer.close();
        }
    }

    /// Nouveau travail pour ce mineur, propre à lui.
    fn new_job(&mut self, id: u64) -> Option<Value> {
        let work = Arc::clone(self.work.as_ref()?);
        let m = self.miners.get_mut(&id)?;
        self.next = self.next.wrapping_add(1);
        let mut tag = vec![self.pool_tag.len() as u8];
        tag.extend_from_slice(&self.pool_tag);
        tag.push(4);
        tag.extend_from_slice(&self.next.to_le_bytes());
        let tpl = &work.template;
        let mut coinbase = coinbase_from_template(tpl, &m.script, &tag);
        let fee = pool_fee(tpl.coinbasevalue, self.fee_script.as_deref());
        if let Some(script) = self.fee_script.as_ref().filter(|_| fee > 0) {
            coinbase.outputs[0].value -= fee;
            let script_pubkey = script.clone();
            coinbase.outputs.insert(
                1,
                TxOut {
                    value: fee,
                    script_pubkey,
                },
            );
        }
        let root = work
            .branch
            .iter()
            .fold(coinbase.txid(), |a, b| sha256d(&[a, *b].concat()));
        let block = network_difficulty(tpl.bits) * 4_294_967_296.0;
        let job = Job {
            id: format!("{:08x}", self.next),
            coinbase,
            header: BlockHeader {
                version: tpl.version,
                prev_block: tpl.previousblockhash,
                merkle_root: root,
                time: tpl.curtime,
                bits: tpl.bits,
                nonce: 0,
            },
            target: share_target(m.difficulty, tpl.bits),
            difficulty: m.difficulty.min(block as u64),
            nonces: HashSet::new(),
            work,
        };
        let json = job.to_json();
        m.jobs.push_back(job);
        if m.jobs.len() > JOBS_KEPT {
            m.jobs.pop_front();
        }
        Some(json)
    }

    fn send_job(&mut self, id: u64) {
        if let Some(job) = self.new_job(id) {
            let m = json!({ "jsonrpc": "2.0", "method": "job", "params": job });
            let _ = send_json(&self.miners[&id].writer, &m);
        }
    }

    fn login(
        &mut self,
        id: u64,
        name: &str,
        script: Vec<u8>,
        writer: SharedWriter,
    ) -> Option<Value> {
        // La chaîne a pu avancer depuis le dernier passage : jamais un travail déjà périmé.
        self.poll().ok()?;
        self.stats.lock().unwrap().arrived(name);
        self.miners.insert(
            id,
            Miner {
                writer,
                name: name.into(),
                script,
                difficulty: START_DIFFICULTY,
                jobs: VecDeque::new(),
                window: (Instant::now(), 0),
                bad: 0,
            },
        );
        self.new_job(id)
    }

    /// Tout ce qui se vérifie sans calcul.
    fn claim(&mut self, id: u64, p: &Value) -> Result<Claim, Refused> {
        let no = |why| Refused { why, cut: false };
        let tip = self.work.as_ref().map(|w| w.template.previousblockhash);
        let m = self.miners.get_mut(&id).ok_or(Refused {
            why: "Unauthenticated",
            cut: true,
        })?;
        let text = |key: &str| p[key].as_str().and_then(from_hex);
        let nonce = text("nonce")
            .and_then(|n| n.try_into().ok())
            .map(u32::from_le_bytes);
        let result: Option<Hash256> = text("result").and_then(|r| r.try_into().ok());
        let (Some(nonce), Some(result)) = (nonce, result) else {
            return Err(Refused {
                why: "Malformed share",
                cut: true,
            });
        };
        let job = m
            .jobs
            .iter_mut()
            .find(|j| Some(j.id.as_str()) == p["job_id"].as_str());
        let job = job.ok_or(no("Invalid job id"))?;
        if Some(job.header.prev_block) != tip {
            return Err(no("Block expired"));
        }
        if top(&result) >= job.target {
            return Err(no("Low difficulty share"));
        }
        if !job.nonces.insert(nonce) {
            return Err(no("Duplicate share"));
        }
        let header = BlockHeader {
            nonce,
            ..job.header
        };
        Ok(Claim {
            header,
            seed: job.work.seed,
            result,
        })
    }

    /// La part est juste : la compter, régler la difficulté, et rendre le bloc si elle en vaut un.
    fn accept(&mut self, id: u64, claim: &Claim) -> Option<(Block, u32, String)> {
        let m = self.miners.get_mut(&id)?;
        m.bad = 0;
        let same = |j: &&Job| {
            BlockHeader {
                nonce: 0,
                ..claim.header
            } == j.header
        };
        let job = m.jobs.iter().find(same)?;
        let target = compact_to_target(claim.header.bits)?;
        let block = randomx::meets(claim.result, &target).then(|| {
            let tpl = &job.work.template;
            let mut txs = vec![job.coinbase.clone()];
            txs.extend(tpl.transactions.iter().map(|t| t.tx.clone()));
            let block = Block {
                header: claim.header,
                txs,
            };
            (block, tpl.height, m.name.clone())
        });
        let mut stats = self.stats.lock().unwrap();
        stats.record_accepted(&m.name, job.difficulty as f64 / 4_294_967_296.0);
        drop(stats);
        m.window.1 += 1;
        let took = m.window.0.elapsed().as_secs_f64();
        if m.window.1 >= 5 || took > 3.0 * SHARE_SECS {
            let rate = job.difficulty as f64 * m.window.1 as f64 / took.max(0.5);
            let (low, high) = (m.difficulty as f64 / 4.0, m.difficulty as f64 * 4.0);
            let next = ((rate * SHARE_SECS).clamp(low, high) as u64).max(MIN_DIFFICULTY);
            m.window = (Instant::now(), 0);
            // Un petit écart ne vaut pas un nouveau travail.
            if next.abs_diff(m.difficulty) * 4 > m.difficulty {
                m.difficulty = next;
                self.send_job(id);
            }
        }
        block
    }
}

/// Ouvre la porte des processeurs.
pub fn start(node: &Arc<Mutex<LocalNode>>, cfg: CpuPoolConfig) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.listen_addr)?;
    eprintln!(
        "minage par processeur (RandomX) à l'écoute sur {}",
        listener.local_addr()?
    );
    if !(1..=75).contains(&cfg.pool_tag.len()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "identifiant de pool invalide",
        ));
    }
    let mut server = CpuPool::new(Arc::clone(node), cfg.fee_script);
    server.pool_tag = cfg.pool_tag;
    let pool = Arc::new(Mutex::new(server));
    let state = Arc::clone(&pool);
    std::thread::spawn(move || {
        let mut last = String::new();
        loop {
            let e = state.lock().unwrap().poll().err().unwrap_or_default();
            if e != last && !e.is_empty() && e != CPU_TURN_OVER {
                eprintln!("minage par processeur en attente : {e}");
            }
            last = e;
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    std::thread::spawn(move || {
        let (each, all) = (Slots::default(), Slots::default());
        for (id, stream) in (0u64..).zip(listener.incoming()) {
            let Ok(stream) = stream else { continue };
            let Ok(peer) = stream.peer_addr() else {
                continue;
            };
            let ip = peer.ip().to_canonical();
            // Derrière un relais, tous les mineurs ont l'adresse de cette machine.
            let here = if ip.is_loopback() {
                MAX_RELAYED
            } else {
                MAX_PER_IP
            };
            let slot = each.take(ip, here);
            let slots = slot.zip(all.take(Ipv4Addr::UNSPECIFIED.into(), MAX_MINERS));
            let Some(slots) = slots else { continue };
            let pool = Arc::clone(&pool);
            let _ = std::thread::Builder::new().spawn(move || {
                let _slots = slots;
                if let Ok(writer) = stream.try_clone().and_then(Outbox::start) {
                    let _ = serve(stream, &writer, &pool, id);
                    // Laisser partir la dernière réponse
                    std::thread::sleep(Duration::from_millis(200));
                    writer.close();
                    pool.lock().unwrap().remove(id);
                }
            });
        }
    });
    Ok(())
}

fn serve(
    stream: TcpStream,
    writer: &SharedWriter,
    pool: &Mutex<CpuPool>,
    id: u64,
) -> std::io::Result<()> {
    stream.set_nodelay(true).ok();
    let mut reader = BufReader::new(stream);
    let start = Instant::now();
    let mut logged = false;
    let mut leave_at = start + LOGIN_TIMEOUT;
    let (mut period, mut messages) = (start, 0);
    loop {
        let Some(line) = read_line_before(&mut reader, Some(leave_at))? else {
            return Ok(());
        };
        if period.elapsed() >= MESSAGE_PERIOD {
            (period, messages) = (Instant::now(), 0);
        }
        messages += 1;
        if messages > MAX_MESSAGES {
            return Ok(());
        }
        let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
            return Ok(());
        };
        let reply = |result: Result<Value, &str>| {
            let (result, error) = match result {
                Ok(r) => (r, Value::Null),
                Err(e) => (Value::Null, json!({ "code": -1, "message": e })),
            };
            let m = json!({ "id": req["id"], "jsonrpc": "2.0", "error": error, "result": result });
            send_json(writer, &m)
        };
        match req["method"].as_str() {
            Some("login") if !logged => {
                let name = req["params"]["login"].as_str().unwrap_or("");
                // XMRig n'exige pas de nom d'appareil
                let full = match name.contains('.') {
                    true => name.to_string(),
                    false => format!("{name}.cpu"),
                };
                let Ok(script) = authorize_payout(&full, "") else {
                    return reply(Err("Invalid BXL address"));
                };
                let asked = Instant::now();
                let job = loop {
                    let mut p = pool.lock().unwrap();
                    let job = p.login(id, &full, script.clone(), Arc::clone(writer));
                    // Pas encore de RandomX : inutile de faire attendre.
                    let early = p.work.is_none() && p.idle == "bad-algo";
                    drop(p);
                    if job.is_some() || early || asked.elapsed() >= TURN_WAIT {
                        break job;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                };
                let Some(job) = job else {
                    let early = pool.lock().unwrap().idle == "bad-algo";
                    return reply(Err(match early {
                        true => "RandomX mining has not started yet",
                        false => "CPU turn is over, waiting for the next SHA-256d block",
                    }));
                };
                logged = true;
                leave_at = Instant::now() + IDLE;
                reply(Ok(
                    json!({ "id": id.to_string(), "job": job, "status": "OK",
                    "extensions": ["algo", "keepalive"] }),
                ))?;
            }
            Some("submit") if logged => {
                let claim = pool.lock().unwrap().claim(id, &req["params"]);
                let done =
                    claim.and_then(
                        |c| match randomx::hash(&c.seed, &randomx::input(&c.header)) {
                            Ok(h) if h == c.result => Ok(c),
                            Ok(_) => Err(Refused {
                                why: "Wrong result",
                                cut: true,
                            }),
                            Err(_) => Err(Refused {
                                why: "Server busy",
                                cut: false,
                            }),
                        },
                    );
                match done {
                    Ok(claim) => {
                        leave_at = Instant::now() + IDLE;
                        let found = pool.lock().unwrap().accept(id, &claim);
                        if let Some((block, height, name)) = found {
                            let sent = pool.lock().unwrap().source.submit_block(&block);
                            match sent {
                                Ok(()) => {
                                    eprintln!("bloc RandomX {height} trouvé par {name}");
                                    let paid = block.txs[0].outputs[0].value;
                                    let stats = Arc::clone(&pool.lock().unwrap().stats);
                                    let hash = block.header.hash();
                                    stats
                                        .lock()
                                        .unwrap()
                                        .record_block(&name, height, hash, paid);
                                }
                                Err(e) => eprintln!("bloc RandomX {height} refusé : {e}"),
                            }
                        }
                        reply(Ok(json!({ "status": "OK" })))?;
                    }
                    Err(r) => {
                        reply(Err(r.why))?;
                        let mut p = pool.lock().unwrap();
                        if let Some(m) = p.miners.get(&id) {
                            p.stats.lock().unwrap().record_rejected(&m.name);
                        }
                        let bad = p.miners.get_mut(&id).map_or(u32::MAX, |m| {
                            m.bad += 1;
                            m.bad
                        });
                        if r.cut || bad > MAX_BAD {
                            return Ok(());
                        }
                    }
                }
            }
            Some("keepalived") if logged => reply(Ok(json!({ "status": "KEEPALIVED" })))?,
            _ => return reply(Err("Unauthenticated")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::open_node;
    use crate::params;
    use std::io::{BufRead, Write};

    fn pool(name: &str) -> (Arc<Mutex<LocalNode>>, CpuPool) {
        params::TEST_CPU.with(|c| c.set(Some((3, 0x207f_ffff))));
        let dir = std::env::temp_dir().join(format!("monnaie-cpu-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let node = Arc::new(Mutex::new(open_node(&dir).unwrap()));
        generate(&node, 3, "sha256d");
        (Arc::clone(&node), CpuPool::new(node, Some(vec![0x52])))
    }

    fn address() -> String {
        crate::address::p2wpkh_address(&[7; 20])
    }

    fn generate(node: &Arc<Mutex<LocalNode>>, n: u32, algo: &str) {
        let p = json!([n, address(), algo]);
        crate::mining::dispatch_rpc("generate", &p, node).unwrap();
    }

    fn outbox() -> (SharedWriter, BufReader<TcpStream>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let far = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        far.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (
            Outbox::start(l.accept().unwrap().0).unwrap(),
            BufReader::new(far),
        )
    }

    /// Calcule comme XMRig : à partir du travail reçu seulement.
    fn mine(job: &Value, from: u32) -> Value {
        let mut blob = from_hex(job["blob"].as_str().unwrap()).unwrap();
        assert_eq!((blob.len(), &blob[39..43]), (76, &[0; 4][..]));
        let seed = from_hex(job["seed_hash"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let target = from_hex(job["target"].as_str().unwrap()).unwrap();
        let target = u64::from_le_bytes(target.try_into().unwrap());
        for nonce in from.. {
            blob[39..43].copy_from_slice(&nonce.to_le_bytes());
            let hash = randomx::hash(&seed, &blob).unwrap();
            if top(&hash) < target {
                return json!({ "job_id": job["job_id"], "nonce": to_hex(&nonce.to_le_bytes()),
                    "result": to_hex(&hash) });
            }
        }
        unreachable!()
    }

    #[test]
    fn a_block_found_pays_its_miner() {
        let (node, mut p) = pool("pays");
        p.pool_tag = b"/BXL:nord-2/".to_vec();
        assert_eq!(p.poll(), Ok(true));
        let script = authorize_payout(&format!("{}.pc", address()), "").unwrap();
        let (w, _far) = outbox();
        let job = p.login(1, "x.pc", script.clone(), w).unwrap();
        assert_eq!((&job["algo"], &job["height"]), (&json!("rx/0"), &json!(4)));
        let share = mine(&job, 0);
        let claim = p.claim(1, &share).ok().unwrap();
        assert_eq!(
            randomx::hash(&claim.seed, &randomx::input(&claim.header)),
            Ok(claim.result)
        );
        let (block, height, _) = p.accept(1, &claim).unwrap();
        assert_eq!(
            crate::pool_id::declared(height, &block.txs[0].inputs[0].script_sig),
            Some("nord-2")
        );
        p.source.submit_block(&block).unwrap();
        assert_eq!((height, node.lock().unwrap().utxo.height()), (4, 4));
        let paid = &block.txs[0].outputs[0];
        let all = params::block_subsidy(4);
        assert_eq!((paid.value, &paid.script_pubkey), (all - all / 50, &script));
        let fee = &block.txs[0].outputs[1];
        assert_eq!((fee.value, &fee.script_pubkey), (all / 50, &vec![0x52]));
        // Le tour est fini : les mineurs sont coupés jusqu'au bloc SHA-256d suivant.
        assert_eq!(p.poll(), Err(CPU_TURN_OVER.into()));
        assert!(p.miners.is_empty());
        generate(&node, 1, "sha256d");
        assert_eq!(p.poll(), Ok(true));
    }

    #[test]
    fn bad_shares_get_their_reason() {
        let (node, mut p) = pool("bad");
        p.poll().unwrap();
        let (w, _far) = outbox();
        let job = p.login(1, "x.pc", vec![0x51], w).unwrap();
        let why = |p: &mut CpuPool, s: &Value| p.claim(1, s).err().map(|r| (r.why, r.cut));
        let good = mine(&job, 0);
        let mut weak = good.clone();
        weak["result"] = json!("ff".repeat(32));
        assert_eq!(why(&mut p, &weak), Some(("Low difficulty share", false)));
        assert_eq!(why(&mut p, &good), None);
        assert_eq!(why(&mut p, &good), Some(("Duplicate share", false)));
        let mut other = good.clone();
        other["job_id"] = json!("zz");
        assert_eq!(why(&mut p, &other), Some(("Invalid job id", false)));
        for (key, value) in [("nonce", "12"), ("nonce", "zz000000"), ("result", "00")] {
            let mut s = good.clone();
            s[key] = json!(value);
            assert_eq!(why(&mut p, &s), Some(("Malformed share", true)), "{key}");
        }
        // Un bloc SHA-256d arrive : l'ancien travail ne vaut plus rien, sans faute du mineur.
        let late = mine(
            &job,
            u32::from_le_bytes(
                from_hex(good["nonce"].as_str().unwrap())
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ) + 1,
        );
        generate(&node, 1, "sha256d");
        p.poll().unwrap();
        assert_eq!(why(&mut p, &late), Some(("Block expired", false)));
    }

    #[test]
    fn login_after_a_block_gets_fresh_work() {
        let (node, mut p) = pool("fresh");
        p.poll().unwrap();
        generate(&node, 1, "sha256d");
        let (w, _far) = outbox();
        assert_eq!(p.login(1, "x.pc", vec![0x51], w).unwrap()["height"], 5);
        generate(&node, 1, "randomx");
        let (w, _far) = outbox();
        assert_eq!(p.login(2, "x.pc", vec![0x51], w), None);
    }

    #[test]
    fn a_share_is_never_harder_than_the_block() {
        for (difficulty, bits) in [
            (10_000, 0x207f_ffff),
            (1_000_000, 0x1f08_0000),
            (1, 0x1f08_0000),
        ] {
            let block = compact_to_target(bits).unwrap();
            let mut edge = block;
            edge.reverse(); // le plus mauvais résultat qui fait un bloc
            assert!(randomx::meets(edge, &block) && top(&edge) < share_target(difficulty, bits));
        }
        assert_eq!(share_target(1 << 20, 0x1c00_ffff), u64::MAX / (1 << 20));
    }

    #[test]
    fn too_early_is_said_at_once() {
        let (node, mut p) = pool("early");
        params::TEST_CPU.with(|c| c.set(Some((50, 0x207f_ffff))));
        assert_eq!(p.poll(), Err("bad-algo".into()));
        let p = Mutex::new(p);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut far = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let login = json!({ "id": 1, "method": "login", "params": { "login": address() } });
        far.write_all(format!("{login}\n").as_bytes()).unwrap();
        let near = l.accept().unwrap().0;
        let writer = Outbox::start(near.try_clone().unwrap()).unwrap();
        serve(near, &writer, &p, 1).unwrap();
        let mut line = String::new();
        BufReader::new(far).read_line(&mut line).unwrap();
        assert!(line.contains("has not started yet"), "{line}");
        drop(node);
    }

    #[test]
    fn a_place_is_for_those_who_mine() {
        let (_node, mut p) = pool("idle");
        p.poll().unwrap();
        let p = Mutex::new(p);
        let connect = || {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let far = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let near = l.accept().unwrap().0;
            (far, Outbox::start(near.try_clone().unwrap()).unwrap(), near)
        };
        let login = json!({ "id": 1, "method": "login", "params": { "login": address() } });
        let alive = json!({ "id": 2, "method": "keepalived", "params": {} });
        // Dire qu'on est là ne suffit pas à garder sa place.
        let (mut far, writer, near) = connect();
        far.write_all(format!("{login}\n").as_bytes()).unwrap();
        let line = format!("{alive}\n");
        let talk = std::thread::spawn(move || {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                let _ = far.write_all(line.as_bytes());
            }
        });
        let began = Instant::now();
        assert!(serve(near, &writer, &p, 1).is_err());
        assert!(began.elapsed() < Duration::from_millis(2_500));
        talk.join().unwrap();
        // Ni en envoyer sans fin.
        let (mut far, writer, near) = connect();
        let flood = format!("{login}\n") + &format!("{alive}\n").repeat(400);
        far.write_all(flood.as_bytes()).unwrap();
        let began = Instant::now();
        let _ = serve(near, &writer, &p, 2);
        assert!(began.elapsed() < Duration::from_millis(900));
    }

    #[test]
    fn talks_like_a_monero_pool() {
        let (_node, mut p) = pool("talk");
        p.poll().unwrap();
        let p = Mutex::new(p);
        let talk = |lines: &[Value]| -> Vec<Value> {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut far = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            for line in lines {
                far.write_all(format!("{line}\n").as_bytes()).unwrap();
            }
            far.shutdown(std::net::Shutdown::Write).unwrap();
            let near = l.accept().unwrap().0;
            let writer = Outbox::start(near.try_clone().unwrap()).unwrap();
            serve(near, &writer, &p, 9).unwrap();
            p.lock().unwrap().miners.clear();
            std::thread::sleep(Duration::from_millis(50));
            writer.close();
            let lines = BufReader::new(far).lines();
            lines
                .map_while(|l| l.ok())
                .map(|l| serde_json::from_str(&l).unwrap())
                .collect()
        };
        let login = |who: &str| json!({ "id": 1, "method": "login", "params": { "login": who, "pass": "x" } });
        let got = talk(&[
            login(&address()),
            json!({ "id": 2, "method": "keepalived", "params": {} }),
        ]);
        assert_eq!(got[0]["result"]["status"], "OK");
        assert_eq!(got[0]["result"]["job"]["blob"].as_str().unwrap().len(), 152);
        assert_eq!(got[1]["result"]["status"], "KEEPALIVED");
        let got = talk(&[login("pas-une-adresse")]);
        assert_eq!(got[0]["error"]["message"], "Invalid BXL address");
        let got = talk(&[json!({ "id": 1, "method": "submit", "params": {} })]);
        assert_eq!(got[0]["error"]["message"], "Unauthenticated");
        // Un résultat inventé coupe le mineur
        let job = json!({ "id": 3, "method": "submit", "params": { "nonce": "01000000",
            "job_id": format!("{:08x}", p.lock().unwrap().next.wrapping_add(1)), "result": "00".repeat(32) } });
        let got = talk(&[login(&address()), job.clone(), job]);
        assert_eq!(
            (got.len(), &got[1]["error"]["message"]),
            (2, &json!("Wrong result"))
        );
    }
}
