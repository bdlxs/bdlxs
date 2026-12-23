//! Client JSON-RPC minimaliste sur HTTP/1.1 (`TcpStream` + `serde_json`) pour
//! interroger le RPC du nœud (portefeuille).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct RpcConfig {
    pub addr: String, // ex: "127.0.0.1:62457"
    pub user: String,
    pub pass: String,
}

#[derive(Debug, Clone)]
pub struct RpcClient {
    cfg: RpcConfig,
    auth_header: String,
}

impl RpcClient {
    pub fn new(cfg: RpcConfig) -> Self {
        let auth_header = basic_auth(&cfg.user, &cfg.pass);
        RpcClient { cfg, auth_header }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let body = json!({
            "jsonrpc": "1.0",
            "id": "monnaie",
            "method": method,
            "params": params,
        })
        .to_string();

        let mut stream = TcpStream::connect(&self.cfg.addr)
            .map_err(|e| format!("RPC connect {}: {e}", self.cfg.addr))?;
        stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(10))).ok();

        let req = format!(
            "POST / HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.cfg.addr,
            self.auth_header,
            body.len(),
            body
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("RPC write: {e}"))?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .map_err(|e| format!("RPC status: {e}"))?;

        let mut content_len: Option<usize> = None;
        loop {
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .map_err(|e| format!("RPC header: {e}"))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().ok();
                }
            }
        }

        let resp_bytes = if let Some(len) = content_len {
            let mut buf = vec![0u8; len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("RPC body: {e}"))?;
            buf
        } else {
            let mut buf = Vec::new();
            reader
                .read_to_end(&mut buf)
                .map_err(|e| format!("RPC body EOF: {e}"))?;
            buf
        };

        let val: Value = serde_json::from_slice(&resp_bytes)
            .map_err(|e| format!("RPC JSON parse ({status_line}): {e}"))?;
        if let Some(err) = val.get("error").filter(|v| !v.is_null()) {
            return Err(format!("RPC {method} error: {err}"));
        }
        Ok(val["result"].clone())
    }

    pub fn get_block_count(&self) -> Result<u32, String> {
        self.call("getblockcount", json!([]))?
            .as_u64()
            .map(|v| v as u32)
            .ok_or_else(|| "getblockcount: attendu u32".into())
    }

    pub fn get_block_hash(&self, height: u32) -> Result<String, String> {
        self.call("getblockhash", json!([height]))?
            .as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "getblockhash: attendu string".into())
    }

    pub fn get_block_header(&self, hash_hex: &str) -> Result<Value, String> {
        self.call("getblockheader", json!([hash_hex, true]))
    }

    pub fn get_txoutset_info(&self) -> Result<Value, String> {
        self.call("gettxoutsetinfo", json!([]))
    }

    pub fn get_block_template(&self, rules: &[&str]) -> Result<Value, String> {
        self.call("getblocktemplate", json!([{"rules": rules}]))
    }

    pub fn submit_block(&self, hex_block: &str) -> Result<Value, String> {
        self.call("submitblock", json!([hex_block]))
    }
}

/// Valeur de l'en-tête `Authorization`.
pub fn basic_auth(user: &str, pass: &str) -> String {
    format!(
        "Basic {}",
        base64_encode(format!("{user}:{pass}").as_bytes())
    )
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_basic_auth() {
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
    }
}
