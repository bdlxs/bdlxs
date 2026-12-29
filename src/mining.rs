//! Interface `TemplateSource`, serveur RPC (`getblocktemplate` / `submitblock`)
//! et source locale branchée sur le nœud.

use crate::block::{merkle_root, Block};
use crate::consensus::{block_reward, required_bits_of, Algo};
use crate::header::{compact_to_target, internal_to_hex, sha256d, Hash256};
use crate::mempool::Mempool;
use crate::params;
use crate::pow::HeaderHistory;
use crate::randomx;
use crate::store::HeaderSink;
use crate::store::{BlockStore, HeaderStore, UndoStore};
use crate::tx::{OutPoint, Transaction, TxIn, TxOut};
use crate::utxo::{Coin, ConnectError};
use crate::utxo_db::UtxoDb;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct TemplateTx {
    pub tx: Transaction,
    pub txid: Hash256,
    pub wtxid: Hash256,
    pub data: Vec<u8>,
    pub fee: i64,
    pub sigops: i64,
    pub depends: Vec<usize>, // indices 1-based dans le template
}

#[derive(Debug, Clone)]
pub struct BlockTemplate {
    pub version: i32,
    pub previousblockhash: Hash256,
    pub height: u32,
    pub curtime: u32,
    pub mintime: u32,
    /// Dernière heure de bloc pour laquelle `bits` est exigé (`u32::MAX` : toujours).
    pub maxtime: u32,
    pub bits: u32,
    pub target: [u8; 32], // big-endian
    pub coinbasevalue: i64,
    pub default_witness_commitment: Option<Vec<u8>>,
    pub transactions: Vec<TemplateTx>,
}

/// Source abstraite de templates de bloc et de soumission (le nœud, ou un faux en test).
pub trait TemplateSource: Send {
    fn get_block_template(&mut self) -> Result<BlockTemplate, String>;
    fn submit_block(&mut self, block: &Block) -> Result<(), String>;
}

// ---------------------------------------------------------------------------------------------
// Source locale : nœud Rust complet
// ---------------------------------------------------------------------------------------------

pub struct LocalNode {
    /// Notifications de la pointe active, si configurées.
    #[cfg(not(target_arch = "wasm32"))]
    pub zmq: Option<crate::zmq::Publisher>,
    pub headers: HeaderStore,
    pub blocks: BlockStore,
    pub undos: UndoStore,
    pub utxo: UtxoDb,
    pub mempool: Mempool,
    /// Tous les en-têtes connus (toutes branches) ; choisit la meilleure chaîne.
    pub tree: crate::headertree::HeaderTree,
    /// Blocs devenus définitifs pour ce nœud.
    pub finality: crate::finality::Finality,
    /// Blocs reçus hors de la chaîne active (en attente de parent, branches concurrentes).
    pub side_blocks: crate::chainstate::BlockCache,
    /// Dernier grand retour en arrière de la chaîne : blocs remplacés, et heure.
    pub undone: Option<(usize, u32)>,
    /// Blocs acceptés localement (minés ici) qu'il reste à diffuser aux pairs.
    pub pending_relay: Vec<Block>,
    /// Transactions entrées par le RPC (portefeuille local) qu'il reste à annoncer.
    pub pending_tx_relay: Vec<Hash256>,
    /// Transactions du portefeuille local, réannoncées jusqu'à leur confirmation, avec
    /// l'heure de leur envoi.
    pub local_txs: std::collections::HashMap<Hash256, LocalTx>,
    /// Reprises de la chaîne ratées de suite, et heure avant laquelle ne pas réessayer.
    pub retry_wait: Option<(u32, Instant)>,
    /// Des pairs sont connus mais aucun n'a encore répondu : pas de template, sauf après
    /// l'échéance s'il y en a une (`None` : attente sans limite).
    pub peer_wait: Option<Option<Instant>>,
    /// Synchronisation observée par le template : (pointe active, dernier progrès).
    pub sync_watch: Option<(Hash256, Instant)>,
    /// Pairs connectés, pour le RPC ; `None` sans réseau.
    pub peer_view: Option<crate::net::PeerView>,
    /// Index des transactions, pour l'explorateur.
    pub tx_index: Arc<Mutex<crate::explorer::TxIndex>>,
    /// Démarrage du nœud.
    pub started: Instant,
    /// Exigé par les commandes RPC sensibles, refusées sans lui (voir `rpcauth`).
    pub rpc_password: Option<String>,
    /// Statistiques du serveur de minage, pour le RPC.
    pub pool_stats: Option<Arc<Mutex<crate::pool::PoolAccounting>>>,
    /// De même pour les processeurs (`cpu_pool`).
    pub cpu_stats: Option<Arc<Mutex<crate::pool::PoolAccounting>>>,
    /// Ni pair configuré ni écoute : mode solo de l'étape 1 (aucun thread réseau).
    pub solo: bool,
}

/// Transactions locales suivies au plus, et durée pendant laquelle elles sont réannoncées.
const MAX_LOCAL_TXS: usize = 1_000;
const LOCAL_TX_KEEP: Duration = Duration::from_secs(14 * 24 * 3600);

/// Une transaction locale n'est oubliée que sous ce nombre de blocs : un changement de chaîne
/// peut retirer celui qui la contient.
const LOCAL_TX_DEPTH: u32 = 100;

/// Transaction du portefeuille local suivie par le nœud.
pub struct LocalTx {
    pub tx: Transaction,
    pub sent: Instant,
    /// Hauteur et hash du dernier bloc connecté qui la contient.
    pub confirmed: Option<(u32, Hash256)>,
}

impl LocalNode {
    /// Attend encore la première réponse d'un pair (voir `peer_wait`).
    pub fn waiting_for_peers(&self) -> bool {
        self.peer_wait
            .is_some_and(|until| until.is_none_or(|t| Instant::now() < t))
    }

    /// Transactions locales encore à confirmer, remises au mempool si elles en sont sorties.
    pub fn local_txids(&mut self) -> Vec<Hash256> {
        let LocalNode {
            headers,
            utxo,
            mempool,
            local_txs,
            tree,
            ..
        } = self;
        let height = utxo.height();
        local_txs.retain(|_, l| {
            if l.confirmed
                .is_some_and(|(h, b)| tree.active_hash_at(h) != Some(b))
            {
                l.confirmed = None; // son bloc a été retiré de la chaîne
            }
            l.sent.elapsed() < LOCAL_TX_KEEP
                && l.confirmed.is_none_or(|(h, _)| height < h + LOCAL_TX_DEPTH)
        });
        let mtp = HeaderHistory::median_time_past(headers, height);
        let mut out = Vec::new();
        for (txid, l) in local_txs.iter().filter(|(_, l)| l.confirmed.is_none()) {
            if mempool.contains(txid)
                || mempool
                    .accept_tx(l.tx.clone(), &mut UtxoReadView(utxo), height, mtp)
                    .is_ok()
            {
                out.push(*txid);
            }
        }
        out
    }
}

/// Vue en lecture seule de l'ensemble UTXO pour le mempool (qui ne fait que lire).
pub(crate) struct UtxoReadView<'a>(pub(crate) &'a mut UtxoDb);

impl crate::utxo::CoinMap for UtxoReadView<'_> {
    fn contains_coin(&mut self, op: &OutPoint) -> Result<bool, ConnectError> {
        Ok(self.0.get(op)?.is_some())
    }
    fn get_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        self.0.get(op)
    }
    fn insert_coin(&mut self, _op: OutPoint, _coin: Coin) {}
    fn remove_coin(&mut self, op: &OutPoint) -> Result<Option<Coin>, ConnectError> {
        self.0.get(op)
    }
}

/// Taille maximale d'une requête RPC (corps).
pub const MAX_RPC_BODY: usize = 4 * 1024 * 1024;
/// Nombre maximal de scripts par appel `listunspent`.
pub const MAX_LISTUNSPENT_SCRIPTS: usize = 100;

/// Sans progrès de la synchronisation pendant ce délai, les templates reprennent sur la
/// pointe active : un bloc annoncé mais jamais fourni ne doit pas arrêter le minage.
pub const SYNC_STALL: Duration = Duration::from_secs(120);

pub struct LocalTemplateSource {
    pub node: Arc<Mutex<LocalNode>>,
    algo: Algo,
}

/// Le dernier bloc est un bloc RandomX : le suivant ne peut pas en être un.
pub const CPU_TURN_OVER: &str = "tour des processeurs fini : attente d'un bloc SHA-256d";

impl LocalTemplateSource {
    pub fn new(node: Arc<Mutex<LocalNode>>) -> Self {
        Self::of(node, Algo::Sha256d)
    }

    /// Blocs à miner avec cet algorithme.
    pub fn of(node: Arc<Mutex<LocalNode>>, algo: Algo) -> Self {
        LocalTemplateSource { node, algo }
    }

    /// Graine RandomX du bloc `height` de la chaîne active.
    pub fn seed(&self, height: u32) -> Result<Hash256, String> {
        let mut n = self.node.lock().unwrap();
        let seed = n.headers.seed(randomx::seed_height(height));
        seed.ok_or_else(|| crate::consensus::UNREADABLE.into())
    }
}

/// `"randomx"` : les blocs des processeurs. Sinon SHA-256d.
fn algo_param(v: &Value) -> Result<Algo, String> {
    match v.as_str() {
        None | Some("sha256d") => Ok(Algo::Sha256d),
        Some("randomx") => Ok(Algo::RandomX),
        Some(_) => Err("algorithme inconnu : sha256d ou randomx".into()),
    }
}

/// Calcule le script `OP_RETURN` d'engagement SegWit (BIP141) pour un ensemble de transactions.
pub fn witness_commitment_script(txs: &[Transaction]) -> Vec<u8> {
    let mut wtxids = Vec::with_capacity(txs.len() + 1);
    wtxids.push([0u8; 32]); // coinbase wtxid = 0
    for tx in txs {
        wtxids.push(tx.wtxid());
    }
    let (wroot, _) = merkle_root(wtxids);
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(&wroot);
    // witness reserved value = 0..0
    let commit = sha256d(&buf);
    let mut spk = Vec::with_capacity(38);
    spk.push(0x6a); // OP_RETURN
    spk.push(0x24); // 36 bytes
    spk.extend_from_slice(&[0xaa, 0x21, 0xa9, 0xed]);
    spk.extend_from_slice(&commit);
    spk
}

impl TemplateSource for LocalTemplateSource {
    fn get_block_template(&mut self) -> Result<BlockTemplate, String> {
        let mut n = self.node.lock().unwrap();
        // Erreur de disque passée : le changement de chaîne interrompu est repris ici aussi.
        crate::chainstate::retry(&mut n);
        let prev_h = HeaderSink::height(&n.headers);
        let prev_hash = n.headers.tip_hash();
        if n.utxo.tip() != prev_hash {
            return Err("changement de chaîne interrompu par une erreur de disque".into());
        }
        if n.waiting_for_peers() {
            return Err("en attente d'un premier pair avant de miner".into());
        }
        // Garde d'IBD : on ne mine que sur la meilleure chaîne connue. Une fois l'attente du
        // premier pair passée, perdre ses pairs n'arrête pas le minage.
        let (best, active) = (n.tree.best_tip(), n.tree.active_tip());
        if !n.tree.is_allowed(&active) {
            return Err(
                "attente du bloc définitif ou de la chaîne choisie (voir `monnaie chain list`)"
                    .into(),
            );
        }
        if best == active {
            n.sync_watch = None;
        } else {
            // Seul progrès compté : un bloc de la meilleure branche connecté. Ni un en-tête de
            // plus ni un bloc miné ici sur notre propre branche ne relancent l'attente.
            let on_best = n.tree.fork_point() == n.utxo.height();
            let since = match n.sync_watch {
                Some((a, since)) if a == active || !on_best => since,
                _ => Instant::now(),
            };
            n.sync_watch = Some((active, since));
            if since.elapsed() < SYNC_STALL {
                return Err("nœud pas à jour : synchronisation en cours".into());
            }
        }
        if n.utxo.height() != prev_h || n.utxo.tip() != prev_hash {
            return Err(format!(
                "synchronisation en cours (UTXO à {}, en-têtes à {prev_h})",
                n.utxo.height()
            ));
        }
        let height = prev_h + 1;
        let min_time = crate::consensus::min_time(&mut n.headers, prev_h);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(min_time);
        let curtime = now.max(min_time);
        if curtime > now.saturating_add(crate::consensus::max_future(height)) {
            return Err("dernier bloc daté trop loin devant l'horloge : attente".into());
        }

        let version = params::VERSION_TOP_BITS
            | match self.algo {
                Algo::Sha256d => 0,
                Algo::RandomX => params::VERSION_RANDOMX,
            };
        let version = version as i32;
        // Avec le secours (ASERT), `bits` ne vaut que pour une plage d'heures.
        let (bits, from, until) = required_bits_of(&mut n.headers, prev_h, curtime, self.algo)
            .map_err(|e| match e {
                "randomx-twice" => CPU_TURN_OVER,
                e => e,
            })?;
        let target = compact_to_target(bits).ok_or("bits invalide")?;

        let selected = n.mempool.select_for_block(
            params::MAX_BLOCK_WEIGHT - 4_000,
            params::MAX_BLOCK_SIGOPS_COST - 400,
        );
        let mut total_fees = 0i64;
        let mut txs_only = Vec::with_capacity(selected.len());
        let mut template_txs = Vec::with_capacity(selected.len());
        for entry in selected {
            total_fees += entry.fee;
            let data = entry.tx.serialize(true);
            txs_only.push(entry.tx.clone());
            template_txs.push(TemplateTx {
                tx: entry.tx,
                txid: entry.txid,
                wtxid: txs_only.last().unwrap().wtxid(),
                data,
                fee: entry.fee,
                sigops: entry.sigops_cost,
                depends: vec![],
            });
        }

        let has_witness = txs_only.iter().any(|t| !t.witnesses.is_empty());
        let default_witness_commitment = has_witness.then(|| witness_commitment_script(&txs_only));
        let coinbasevalue = block_reward(height, total_fees);

        Ok(BlockTemplate {
            version,
            previousblockhash: prev_hash,
            height,
            curtime,
            mintime: from.max(min_time),
            maxtime: until,
            bits,
            target,
            coinbasevalue,
            default_witness_commitment,
            transactions: template_txs,
        })
    }

    fn submit_block(&mut self, block: &Block) -> Result<(), String> {
        block
            .check_basic()
            .map_err(|e| format!("check_basic: {e}"))?;
        let mut n = self.node.lock().unwrap();
        if block.header.prev_block != n.utxo.tip() {
            return Err("prev_block ne prolonge pas la pointe".into());
        }
        match crate::chainstate::add_block(&mut n, block.clone()) {
            Ok(crate::chainstate::BlockOutcome::Connected(_))
                if !n.tree.is_active(&block.header.hash()) =>
            {
                Err("la chaîne vient de changer : bloc écarté".into())
            }
            Ok(crate::chainstate::BlockOutcome::Connected(_)) => {
                n.pending_relay.push(block.clone());
                Ok(())
            }
            Ok(crate::chainstate::BlockOutcome::Duplicate) => Err("duplicate".into()),
            Ok(crate::chainstate::BlockOutcome::Stored) => {
                Err("bloc gardé hors de la chaîne active".into())
            }
            Err(crate::chainstate::BlockReject::Invalid(r)) => Err(r),
            Err(e) => Err(format!("{e:?}")),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Serveur JSON-RPC Rust (`getblocktemplate`, `submitblock`, `getblockcount`, ...)
// ---------------------------------------------------------------------------------------------

pub fn template_to_json(t: &BlockTemplate) -> Value {
    let txs: Vec<Value> = t
        .transactions
        .iter()
        .map(|tx| {
            json!({
                "data": to_hex(&tx.data),
                "txid": internal_to_hex(&tx.txid),
                "hash": internal_to_hex(&tx.wtxid),
                "fee": tx.fee,
                "sigops": tx.sigops,
                "depends": tx.depends,
            })
        })
        .collect();
    let mut obj = json!({
        "version": t.version,
        "previousblockhash": internal_to_hex(&t.previousblockhash),
        "transactions": txs,
        "coinbaseaux": { "flags": "" },
        "coinbasevalue": t.coinbasevalue,
        "target": to_hex(&t.target),
        "mintime": t.mintime,
        "mutable": ["time", "transactions", "prevblock"],
        "noncerange": "00000000ffffffff",
        "sigoplimit": params::MAX_BLOCK_SIGOPS_COST,
        "weightlimit": params::MAX_BLOCK_WEIGHT,
        "curtime": t.curtime,
        "bits": format!("{:08x}", t.bits),
        "height": t.height,
    });
    if t.maxtime != u32::MAX {
        obj["maxtime"] = json!(t.maxtime);
    }
    if let Some(ref wc) = t.default_witness_commitment {
        obj["default_witness_commitment"] = json!(to_hex(wc));
    }
    obj
}

pub fn serve_rpc(listener: TcpListener, node: Arc<Mutex<LocalNode>>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let node = Arc::clone(&node);
        std::thread::spawn(move || {
            let _ = handle_rpc_conn(stream, node);
        });
    }
}

pub(crate) fn handle_rpc_conn(
    mut stream: TcpStream,
    node: Arc<Mutex<LocalNode>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    reader.read_line(&mut req_line)?;
    let mut content_len = 0usize;
    let mut from_browser = false;
    let mut auth = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(usize::MAX);
            }
            if k.eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_string());
            }
            // Une page web peut viser 127.0.0.1 : toute requête portant Origin est refusée.
            if k.eq_ignore_ascii_case("origin") {
                from_browser = true;
            }
        }
    }
    if from_browser {
        stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return Ok(());
    }
    if content_len > MAX_RPC_BODY {
        stream.write_all(
            b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return Ok(());
    }
    let mut body = vec![0u8; content_len];
    reader.read_exact(&mut body)?;
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req["method"].as_str().unwrap_or("");
    let params_val = &req["params"];

    let allowed = !crate::rpcauth::is_protected(method) || {
        let password = node.lock().unwrap().rpc_password.clone();
        crate::rpcauth::check(password.as_deref(), auth.as_deref())
    };
    let res = if allowed {
        dispatch_rpc(method, params_val, &node)
    } else {
        Err(format!(
            "{method} : mot de passe du nœud requis, passer par `monnaie chain`"
        ))
    };
    let resp = match res {
        Ok(res) => json!({ "result": res, "error": null, "id": id }),
        // Jamais traduit : le portefeuille reconnaît un refus à ce texte (`wallet::REFUSED`).
        Err(msg) => {
            json!({ "result": null, "error": { "code": -1, "message": msg }, "id": id })
        }
    };
    let payload = resp.to_string();
    let http = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(http.as_bytes())
}

/// Blocs minés au plus par appel `generate`.
pub const MAX_GENERATE: u64 = 1_000;

/// `generate` mine sur le CPU : réservé au regtest.
pub(crate) fn generate_allowed(network: params::Network) -> Result<(), String> {
    match network {
        params::Network::Regtest => Ok(()),
        _ => Err("generate : réservé au regtest".into()),
    }
}

/// Mine `count` blocs vers `script` ; renvoie leurs hashes. Le verrou du nœud n'est pas tenu
/// pendant la recherche du nonce.
fn generate(
    node: &Arc<Mutex<LocalNode>>,
    count: u64,
    script: &[u8],
    algo: Algo,
) -> Result<Vec<String>, String> {
    let mut src = LocalTemplateSource::of(Arc::clone(node), algo);
    let mut hashes = Vec::new();
    for _ in 0..count {
        let tpl = src.get_block_template()?;
        let seed = src.seed(tpl.height)?;
        let mut block = block_from_template(&tpl, script);
        let good = |h: &crate::header::BlockHeader| match algo {
            Algo::Sha256d => Ok(h.check_pow()),
            Algo::RandomX => randomx::check(h, &seed),
        };
        while !good(&block.header)? {
            block.header.nonce = block.header.nonce.wrapping_add(1);
            if block.header.nonce == 0 {
                // Tous les nonces essayés : heure et difficulté à jour.
                block = block_from_template(&src.get_block_template()?, script);
            }
        }
        src.submit_block(&block)?;
        hashes.push(internal_to_hex(&block.header.hash()));
    }
    Ok(hashes)
}

/// Transaction de minage payant `script` ; `tag` : ce que le mineur ajoute à la hauteur.
pub(crate) fn coinbase_from_template(
    tpl: &BlockTemplate,
    script: &[u8],
    tag: &[u8],
) -> Transaction {
    let mut outputs = vec![TxOut {
        value: tpl.coinbasevalue,
        script_pubkey: script.to_vec(),
    }];
    let mut witnesses = vec![];
    if let Some(wc) = &tpl.default_witness_commitment {
        outputs.push(TxOut {
            value: 0,
            script_pubkey: wc.clone(),
        });
        witnesses = vec![vec![vec![0u8; 32]]];
    }
    let mut script_sig = crate::block::encode_bip34_height(tpl.height);
    script_sig.extend_from_slice(tag);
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
        outputs,
        witnesses,
        lock_time: 0,
    }
}

/// Bloc complet (nonce à trouver) payant `script`.
fn block_from_template(tpl: &BlockTemplate, script: &[u8]) -> Block {
    let coinbase = coinbase_from_template(tpl, script, b"\x08generate");
    let mut txs = vec![coinbase];
    txs.extend(tpl.transactions.iter().map(|t| t.tx.clone()));
    let mut block = Block {
        header: crate::header::BlockHeader {
            version: tpl.version,
            prev_block: tpl.previousblockhash,
            merkle_root: [0; 32],
            time: tpl.curtime,
            bits: tpl.bits,
            nonce: 0,
        },
        txs,
    };
    block.header.merkle_root = block.compute_merkle_root().0;
    block
}

pub(crate) fn dispatch_rpc(
    method: &str,
    params_val: &Value,
    node: &Arc<Mutex<LocalNode>>,
) -> Result<Value, String> {
    match method {
        "getblockcount" => match node.try_lock() {
            Ok(n) => Ok(json!(HeaderSink::height(&n.headers))),
            Err(_) => Ok(json!(crate::node::headers_height())),
        },
        "getblockhash" => {
            let h = params_val[0].as_u64().ok_or("height attendu")? as u32;
            let n = node.lock().unwrap();
            let hash = n.headers.hash_at(h).ok_or("hauteur inconnue")?;
            Ok(json!(internal_to_hex(&hash)))
        }
        "getblockchaininfo" => {
            let n = match node.try_lock() {
                Ok(n) => n,
                Err(_) => {
                    return Ok(json!({
                        "chain": params::chain().network.name(),
                        "blocks": crate::node::utxo_height(),
                        "headers": crate::node::headers_height(),
                        "initialblockdownload": true,
                    }));
                }
            };
            Ok(json!({
                "chain": params::chain().network.name(),
                "blocks": n.utxo.height(),
                "headers": HeaderSink::height(&n.headers),
                "bestblockhash": internal_to_hex(&n.utxo.tip()),
                "initialblockdownload": n.waiting_for_peers()
                    || n.tree.best_tip() != n.tree.active_tip()
                    || !n.tree.is_allowed(&n.tree.active_tip())
                    || n.utxo.height() != HeaderSink::height(&n.headers),
            }))
        }
        "getzmqnotifications" => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(zmq) = &node.lock().unwrap().zmq {
                return Ok(json!([{
                    "type": "pubhashblock",
                    "address": format!("tcp://{}", zmq.local_addr()),
                    "hwm": crate::zmq::HWM,
                }]));
            }
            Ok(json!([]))
        }
        "getbestblockhash" => {
            let n = node.lock().unwrap();
            Ok(json!(internal_to_hex(&n.utxo.tip())))
        }
        // Chaînes connues : celle du nœud, et les autres avec le point de séparation.
        "getchains" => {
            let n = node.lock().unwrap();
            let last = n.tree.final_block();
            let max = params_val[0].as_u64().unwrap_or(10).min(1_000) as usize;
            Ok(json!({
                "final": last.map(|h| internal_to_hex(&h)),
                "final_height": last.map(|_| n.tree.final_height()),
                // Vrai : pas de minage avant de l'avoir retrouvé.
                "waiting_for_final": last.is_some_and(|h| !n.tree.is_active(&h)),
                // Vrai : nœud neuf devant deux longues chaînes, à vérifier.
                "conflict": n.finality.in_doubt(&n.tree),
                "chosen": n.tree.chosen().map(|h| internal_to_hex(&h)),
                "chains": n.tree.tips(max).into_iter().map(|t| json!({
                    "hash": internal_to_hex(&t.hash),
                    "height": t.height,
                    "fork_height": t.fork_height,
                    "work": to_hex(&t.work.to_be_bytes()),
                    "active": t.hash == n.tree.active_tip(),
                    "refused": n.tree.is_refused(&t.hash),
                })).collect::<Vec<_>>(),
            }))
        }
        // Choix manuel : le nœud passe sur la chaîne qui contient ce bloc dès qu'il en a tous les
        // blocs. Un bloc de sa propre chaîne annule un choix en attente, rien d'autre.
        "choosechain" => {
            if params::max_split().is_none() {
                return Err("choosechain : réservé au regtest".into());
            }
            let hash = params_val[0].as_str().and_then(crate::finality::parse_hash);
            let hash = hash.ok_or("hash de bloc attendu")?;
            let mut n = node.lock().unwrap();
            let LocalNode { finality, tree, .. } = &mut *n;
            let last = tree.final_block().map(|h| (h, tree.final_height()));
            let chosen = tree.chosen();
            if !tree.choose(&hash) {
                return Err("bloc inconnu ou invalide".into());
            }
            // Écrit d'abord : après un arrêt brutal au milieu, le nœud reprend ce choix.
            if let Err(e) = finality.save(tree) {
                tree.restore_final(last, chosen);
                return Err(format!("choix abandonné, impossible de l'écrire : {e}"));
            }
            #[cfg(test)]
            if let Some(f) = &n.finality.before_switch {
                f();
            }
            crate::chainstate::retry(&mut n);
            let LocalNode { finality, tree, .. } = &mut *n;
            if let Err(e) = finality.save(tree) {
                eprintln!("chaîne choisie pas enregistrée, nouvel essai plus tard : {e}");
            }
            Ok(json!({
                "tip": internal_to_hex(&n.tree.active_tip()),
                "done": n.tree.is_active(&hash),
            }))
        }
        "getblocks" => crate::explorer::blocks(node, params_val),
        "getrawblock" => crate::explorer::raw_block(&mut node.lock().unwrap(), params_val),
        "getblock" => crate::explorer::block(&mut node.lock().unwrap(), params_val),
        "gettransaction" => {
            let index = Arc::clone(&node.lock().unwrap().tx_index);
            crate::explorer::transaction(node, &index, params_val)
        }
        "getsupply" => crate::explorer::supply(&mut node.lock().unwrap()),
        "getnetworkstats" => crate::explorer::network(&mut node.lock().unwrap()),
        // Sans adresse : totaux. Avec : appareils de cette adresse.
        "getpoolstats" => {
            let address = params_val[0].as_str();
            if let Some(a) = address {
                crate::address::script_from_address(a)?;
            }
            let (stats, cpu) = {
                let n = node.lock().unwrap();
                (
                    n.pool_stats.clone().unwrap_or_default(),
                    n.cpu_stats.clone(),
                )
            };
            let mut report = stats.lock().unwrap().report(address);
            // Les calculs RandomX ne s'ajoutent pas à ceux de SHA-256d.
            if let Some(cpu) = cpu {
                report["randomx"] = cpu.lock().unwrap().report(address);
            }
            Ok(report)
        }
        "getconnectioncount" => {
            let view = node.lock().unwrap().peer_view.clone();
            Ok(json!(view.map_or(0, |v| v.count())))
        }
        "getpeerinfo" => {
            let view = node.lock().unwrap().peer_view.clone();
            let peers = view.map(|v| v.details()).unwrap_or_default();
            // Mêmes noms que Bitcoin Core, pour ses outils. Hauteur inconnue : -1, comme lui.
            let n = node.lock().unwrap();
            let height = |h: Option<u32>| h.map_or(-1, i64::from);
            let show = |p: crate::net::PeerDetails| {
                let best = p.best_known;
                json!({
                    "id": p.id,
                    "addr": p.addr.to_string(),
                    "inbound": p.inbound,
                    "conntime": p.connected,
                    "bytesrecv": p.received,
                    "bytessent": p.sent,
                    "version": p.greeting.as_ref().map_or(0, |g| g.version),
                    "subver": p.greeting.as_ref().map_or("", |g| &g.agent),
                    "startingheight": p.greeting.as_ref().map_or(-1, |g| g.height),
                    "synced_headers": height(best.and_then(|h| n.tree.height_of(&h))),
                    "synced_blocks": height(best.and_then(|h| n.tree.common_with_active(&h))),
                })
            };
            Ok(Value::Array(peers.into_iter().map(show).collect()))
        }
        "uptime" => Ok(json!(node.lock().unwrap().started.elapsed().as_secs())),
        "generate" => {
            generate_allowed(params::chain().network)?;
            let count = params_val[0].as_u64().ok_or("nombre de blocs attendu")?;
            if count > MAX_GENERATE {
                return Err(format!("generate : au plus {MAX_GENERATE} blocs par appel"));
            }
            let addr = params_val[1].as_str().ok_or("adresse attendue")?;
            let script = crate::address::script_from_address(addr)?;
            Ok(json!(generate(
                node,
                count,
                &script,
                algo_param(&params_val[2])?
            )?))
        }
        "getmempoolinfo" => {
            let n = node.lock().unwrap();
            Ok(json!({ "loaded": true, "size": n.mempool.len(),
                "minrate": n.mempool.entry_rate() }))
        }
        "getblocktemplate" => {
            let algo = algo_param(&params_val[0]["algorithm"])?;
            let mut src = LocalTemplateSource::of(Arc::clone(node), algo);
            let tpl = src.get_block_template()?;
            let mut out = template_to_json(&tpl);
            if algo == Algo::RandomX {
                out["seed"] = json!(to_hex(&src.seed(tpl.height)?));
            }
            Ok(out)
        }
        "gettxout" => {
            let args = params_val.as_array().ok_or("parametres invalides")?;

            if !(2..=3).contains(&args.len()) {
                return Err("gettxout: txid, vout, include_mempool".into());
            }

            let txid_hex = args[0].as_str().ok_or("txid invalide")?;

            if txid_hex.len() != 64 {
                return Err("txid invalide".into());
            }

            let mut bytes = from_hex(txid_hex).ok_or("txid hex invalide")?;

            bytes.reverse();

            let txid: [u8; 32] = bytes.try_into().map_err(|_| "txid invalide")?;

            let vout = u32::try_from(args[1].as_u64().ok_or("vout invalide")?)
                .map_err(|_| "vout invalide")?;

            let include_mempool = match args.get(2) {
                Some(v) => v.as_bool().ok_or("include_mempool doit etre un booleen")?,
                None => true,
            };

            let op = crate::tx::OutPoint { txid, vout };
            let mut n = node.lock().unwrap();

            if include_mempool && n.mempool.is_spent(&op) {
                return Ok(Value::Null);
            }

            let tip = n.utxo.height();
            let bestblock = internal_to_hex(&n.utxo.tip());

            if let Some(coin) = n.utxo.get(&op).map_err(|e| e.to_string())? {
                let confirmations = tip
                    .checked_sub(coin.height)
                    .and_then(|v| v.checked_add(1))
                    .ok_or("hauteur UTXO incoherente")?;

                return Ok(json!({
                    "bestblock": bestblock,
                    "txid": internal_to_hex(&op.txid),
                    "vout": op.vout,
                    "value": coin.value,
                    "height": coin.height,
                    "confirmations": confirmations,
                    "coinbase": coin.coinbase,
                    "script": to_hex(&coin.script),
                    "spendable": !coin.coinbase
                        || confirmations >= params::coinbase_maturity(tip + 1),
                    "final": n.tree.is_final(coin.height),
                    "mempool_checked": include_mempool,
                }));
            }

            if include_mempool {
                if let Some(entry) = n.mempool.get(&op.txid) {
                    if let Some(output) = entry.tx.outputs.get(vout as usize) {
                        if output.script_pubkey.first() == Some(&0x6a) {
                            return Ok(Value::Null);
                        }

                        return Ok(json!({
                            "bestblock": bestblock,
                            "txid": internal_to_hex(&op.txid),
                            "vout": op.vout,
                            "value": output.value,
                            "height": null,
                            "confirmations": 0,
                            "coinbase": false,
                            "script": to_hex(&output.script_pubkey),
                            "spendable": true,
                            "final": false,
                            "mempool_checked": true,
                        }));
                    }
                }
            }

            Ok(Value::Null)
        }
        "listunspent" => {
            let scripts: Vec<Vec<u8>> = params_val[0]
                .as_array()
                .ok_or("liste de scripts hex attendue")?
                .iter()
                .map(|v| v.as_str().and_then(from_hex).ok_or("script hex invalide"))
                .collect::<Result<_, _>>()?;
            if scripts.len() > MAX_LISTUNSPENT_SCRIPTS {
                return Err(format!(
                    "au plus {MAX_LISTUNSPENT_SCRIPTS} scripts par appel"
                ));
            }
            let mut n = node.lock().unwrap();
            let tip = n.utxo.height();
            let mut out = Vec::new();
            {
                for (op, coin) in n.utxo.scan_scripts(&scripts).map_err(|e| e.to_string())? {
                    let confirmations = tip + 1 - coin.height;
                    out.push(json!({
                        "txid": internal_to_hex(&op.txid),
                        "vout": op.vout,
                        "value": coin.value,
                        "height": coin.height,
                        "coinbase": coin.coinbase,
                        "confirmations": confirmations,
                        "spendable": !coin.coinbase || confirmations >= params::coinbase_maturity(tip + 1),
                        "script": to_hex(&coin.script),
                        "final": n.tree.is_final(coin.height),
                    }));
                }
            }
            Ok(Value::Array(out))
        }
        "sendrawtransaction" => {
            let raw = params_val[0]
                .as_str()
                .and_then(from_hex)
                .ok_or("hex de transaction attendu")?;
            let tx = Transaction::from_bytes(&raw)
                .map_err(|e| format!("transaction illisible : {e}"))?;
            let mut n = node.lock().unwrap();
            let LocalNode {
                headers,
                utxo,
                mempool,
                ..
            } = &mut *n;
            let height = utxo.height();
            let mtp = HeaderHistory::median_time_past(headers, height);
            let txid = mempool
                .accept_tx(tx.clone(), &mut UtxoReadView(utxo), height, mtp)
                .map_err(|e| format!("transaction refusée : {e}"))?;
            // Envoi d'un visiteur du site : transmis, mais pas répété ensuite. Les places sont comptées.
            let ours = params_val[1] != "visitor";
            if !n.solo {
                n.pending_tx_relay.push(txid);
                if ours && n.local_txs.len() >= MAX_LOCAL_TXS {
                    n.local_txs.retain(|_, l| l.confirmed.is_none());
                }
                if ours && n.local_txs.len() < MAX_LOCAL_TXS {
                    let l = LocalTx {
                        tx,
                        sent: Instant::now(),
                        confirmed: None,
                    };
                    n.local_txs.insert(txid, l);
                }
            }
            Ok(json!(internal_to_hex(&txid)))
        }
        "submitblock" => {
            let hex_blk = params_val[0].as_str().ok_or("hex bloc attendu")?;
            let raw = from_hex(hex_blk).ok_or("hex invalide")?;
            let block = Block::parse(&raw).map_err(|e| format!("parse bloc: {e}"))?;
            let mut src = LocalTemplateSource::new(Arc::clone(node));
            src.submit_block(&block)?;
            Ok(Value::Null)
        }
        _ => Err(format!("méthode RPC inconnue : {method}")),
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Chiffres hexadécimaux → octets. `None` pour tout le reste : le texte vient du réseau, et couper
/// un caractère accentué en deux arrêterait le nœud.
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::from_hex;

    #[test]
    fn from_hex_refuses_anything_but_digit_pairs() {
        assert_eq!(from_hex("00fFa1"), Some(vec![0, 0xff, 0xa1]));
        assert_eq!(from_hex(""), Some(vec![]));
        for bad in [
            "a\u{e9}a",
            "\u{e9}\u{e9}",
            "\u{1f600}",
            "+f",
            "zz",
            "0",
            " 00 ",
        ] {
            assert_eq!(from_hex(bad), None, "{bad}");
        }
    }
}
