//! Interface `TemplateSource`, serveur RPC (`getblocktemplate` / `submitblock`)
//! et source locale branchée sur le nœud.

use crate::block::{merkle_root, Block};
use crate::header::{
    compact_to_target, internal_to_hex, sha256d, BlockHeader, Hash256,
};
use crate::mempool::Mempool;
use crate::params;
use crate::pow::{check_pow, expected_bits, HeaderHistory};
use crate::store::{BlockStore, HeaderStore, UndoStore};
use crate::sync::HeaderSink;
use crate::tx::Transaction;
use crate::utxo_db::UtxoDb;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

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
    pub headers: HeaderStore,
    pub blocks: BlockStore,
    pub undos: UndoStore,
    pub utxo: UtxoDb,
    pub mempool: Mempool,
    /// Blocs acceptés localement (minés ici) qu'il reste à diffuser aux pairs.
    pub pending_relay: Vec<Block>,
    /// Fin du dernier cycle de synchro réussi ; `None` tant que le nœud n'a jamais atteint la pointe.
    pub synced_at: Option<std::time::Instant>,
}

/// Au-delà de cette durée sans cycle de synchro réussi, on refuse de fournir des templates
/// (on risquerait de miner sur une pointe périmée).
pub const MAX_SYNC_AGE_SECS: u64 = 120;

pub struct LocalTemplateSource {
    pub node: Arc<Mutex<LocalNode>>,
}

impl LocalTemplateSource {
    pub fn new(node: Arc<Mutex<LocalNode>>) -> Self {
        LocalTemplateSource { node }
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
        let prev_h = HeaderSink::height(&n.headers);
        let prev_hash = n.headers.tip_hash();
        match n.synced_at {
            Some(t) if t.elapsed().as_secs() <= MAX_SYNC_AGE_SECS => {}
            _ => {
                return Err(
                    "nœud pas à jour : synchronisation en cours ou pairs injoignables".into(),
                )
            }
        }
        if n.utxo.height() != prev_h || n.utxo.tip() != prev_hash {
            return Err(format!(
                "synchronisation en cours (UTXO à {}, en-têtes à {prev_h})",
                n.utxo.height()
            ));
        }
        let height = prev_h + 1;
        let mtp = HeaderHistory::median_time_past(&mut n.headers, prev_h);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(mtp + 1);
        let curtime = now.max(mtp + 1);

        let version = params::VERSION_TOP_BITS as i32;
        let dummy = BlockHeader {
            version,
            prev_block: prev_hash,
            merkle_root: [0u8; 32],
            time: curtime,
            bits: 0,
            nonce: 0,
        };
        let bits = expected_bits(&mut n.headers, prev_h, &dummy);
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
        let coinbasevalue = params::block_subsidy(height) + total_fees;

        Ok(BlockTemplate {
            version,
            previousblockhash: prev_hash,
            height,
            curtime,
            mintime: mtp + 1,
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
        let height = n.utxo.height() + 1;
        if block.header.prev_block != n.utxo.tip() {
            return Err("prev_block ne prolonge pas la pointe".into());
        }
        let LocalNode {
            headers,
            blocks,
            undos,
            utxo,
            mempool,
            ..
        } = &mut *n;
        // Contrôle provisoire (remplacé par consensus::check_block_consensus).
        if block.header.bits != expected_bits(headers, height - 1, &block.header) {
            return Err("consensus: bad-diffbits".into());
        }
        if !check_pow(&block.header) {
            return Err("consensus: high-hash".into());
        }
        let undo = utxo
            .connect_block_with_mtp(block, height, &mut |h| {
                HeaderHistory::median_time_past(headers, h)
            })
            .map_err(|e| format!("connect_block: {e}"))?;
        blocks
            .put(height, &block.serialize(true))
            .map_err(|e| e.to_string())?;
        undos.put_undo(height, &undo).map_err(|e| e.to_string())?;
        HeaderSink::push(headers, block.header, block.header.hash())?;
        blocks.sync().map_err(|e| e.to_string())?;
        undos.sync().map_err(|e| e.to_string())?;
        utxo.flush().map_err(|e| e.to_string())?;
        mempool.remove_for_block(block);
        n.pending_relay.push(block.clone());
        Ok(())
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
    if let Some(ref wc) = t.default_witness_commitment {
        obj["default_witness_commitment"] = json!(to_hex(wc));
    }
    obj
}

pub fn serve_rpc(addr: &str, node: Arc<Mutex<LocalNode>>) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let node = Arc::clone(&node);
        std::thread::spawn(move || {
            let _ = handle_rpc_conn(stream, node);
        });
    }
    Ok(())
}

fn handle_rpc_conn(mut stream: TcpStream, node: Arc<Mutex<LocalNode>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    reader.read_line(&mut req_line)?;
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_len];
    reader.read_exact(&mut body)?;
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req["method"].as_str().unwrap_or("");
    let params_val = &req["params"];

    let resp = match dispatch_rpc(method, params_val, &node) {
        Ok(res) => json!({ "result": res, "error": null, "id": id }),
        Err(msg) => json!({ "result": null, "error": { "code": -1, "message": msg }, "id": id }),
    };
    let payload = resp.to_string();
    let http = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(http.as_bytes())
}

fn dispatch_rpc(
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
                        "chain": "main",
                        "blocks": crate::node::utxo_height(),
                        "headers": crate::node::headers_height(),
                        "initialblockdownload": true,
                    }));
                }
            };
            let fresh = n
                .synced_at
                .map(|t| t.elapsed().as_secs() <= MAX_SYNC_AGE_SECS)
                .unwrap_or(false);
            Ok(json!({
                "chain": "main",
                "blocks": n.utxo.height(),
                "headers": HeaderSink::height(&n.headers),
                "bestblockhash": internal_to_hex(&n.utxo.tip()),
                "initialblockdownload": !fresh || n.utxo.height() != HeaderSink::height(&n.headers),
            }))
        }
        "getmempoolinfo" => {
            let n = node.lock().unwrap();
            Ok(json!({ "loaded": true, "size": n.mempool.len() }))
        }
        "getblocktemplate" => {
            let mut src = LocalTemplateSource::new(Arc::clone(node));
            let tpl = src.get_block_template()?;
            Ok(template_to_json(&tpl))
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

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok())
        .collect()
}
