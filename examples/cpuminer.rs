//! Petit mineur sur processeur pour le réseau de test. Il parle Stratum V1 comme un vrai mineur, et
//! se limite à une puissance choisie.
//!
//! `cargo run --release --example cpuminer -- IP:PORT ADRESSE.nom MH_PAR_SECONDE`
use monnaie::mining::{from_hex, to_hex};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Nonces essayés entre deux pauses.
const BATCH: u32 = 50_000;

#[derive(Default)]
struct Shared {
    extranonce1: Vec<u8>,
    difficulty: f64,
    /// Paramètres du dernier `mining.notify`, et son numéro d'ordre.
    job: Option<Vec<Value>>,
    serial: u64,
    closed: bool,
}

fn sha256d(data: &[u8]) -> [u8; 32] {
    Sha256::digest(Sha256::digest(data)).into()
}

/// Valeur d'un hash (petit-boutiste) en virgule flottante.
fn value(hash: &[u8; 32]) -> f64 {
    hash.iter().rev().fold(0.0, |v, b| v * 256.0 + *b as f64)
}

fn hex(v: &Value) -> Option<Vec<u8>> {
    from_hex(v.as_str()?)
}

/// En-tête (nonce à zéro) du travail `job` avec cet extranonce2.
fn header(job: &[Value], en1: &[u8], en2: &[u8]) -> Option<Vec<u8>> {
    let coinbase = [&hex(job.get(2)?)?, en1, en2, &hex(job.get(3)?)?].concat();
    let mut root = sha256d(&coinbase);
    for branch in job.get(4)?.as_array()? {
        root = sha256d(&[&root[..], &hex(branch)?].concat());
    }
    let word =
        |i: usize| -> Option<Vec<u8>> { Some(hex(job.get(i)?)?.into_iter().rev().collect()) };
    let prev = hex(job.get(1)?)?;
    let prev: Vec<u8> = prev
        .chunks(4)
        .flat_map(|w| w.iter().rev().copied())
        .collect();
    let h = [
        word(5)?,
        prev,
        root.to_vec(),
        word(7)?,
        word(6)?,
        vec![0; 4],
    ]
    .concat();
    (h.len() == 80).then_some(h)
}

fn mine(addr: &str, user: &str, hashes_per_second: f64) -> Result<(), Box<dyn std::error::Error>> {
    let mut out = TcpStream::connect(addr)?;
    out.set_write_timeout(Some(Duration::from_secs(10)))?;
    let input = BufReader::new(out.try_clone()?);
    let shared = Arc::new(Mutex::new(Shared {
        difficulty: 1.0,
        ..Default::default()
    }));
    let writer = Arc::clone(&shared);
    std::thread::spawn(move || {
        for line in input.lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                break;
            };
            let mut s = writer.lock().unwrap();
            match v["method"].as_str() {
                Some("mining.notify") => {
                    s.job = v["params"].as_array().cloned();
                    s.serial += 1;
                }
                Some("mining.set_difficulty") => {
                    s.difficulty = v["params"][0].as_f64().unwrap_or(1.0)
                }
                _ if v["id"] == 1 => s.extranonce1 = hex(&v["result"][1]).unwrap_or_default(),
                _ if v["id"] == 2 && v["result"] != true => eprintln!("refus du nœud : {line}"),
                _ if !v["error"].is_null() => eprintln!("part refusée : {}", v["error"]),
                _ => {}
            }
        }
        writer.lock().unwrap().closed = true;
    });
    let mut send = |v: Value| writeln!(out, "{v}");
    send(json!({"id": 1, "method": "mining.subscribe", "params": ["cpuminer"]}))?;
    send(json!({"id": 2, "method": "mining.authorize", "params": [user, "x"]}))?;

    let mut en2 = 0u32;
    loop {
        let (job, en1, serial, limit) = {
            let s = shared.lock().unwrap();
            if s.closed {
                return Err("connexion fermée".into());
            }
            let Some(job) = s.job.clone().filter(|_| !s.extranonce1.is_empty()) else {
                drop(s);
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let limit = 65_535.0 * 2f64.powi(208) / s.difficulty;
            (job, s.extranonce1.clone(), s.serial, limit)
        };
        en2 = en2.wrapping_add(1);
        let extra = en2.to_be_bytes();
        let h = header(&job, &en1, &extra).ok_or("travail illisible")?;
        // Les 64 premiers octets ne changent pas avec le nonce.
        let start = Sha256::new_with_prefix(&h[..64]);
        let mut nonce = 0u32;
        while nonce < u32::MAX - BATCH {
            let began = Instant::now();
            for n in nonce..nonce + BATCH {
                let mut first = start.clone();
                first.update(&h[64..76]);
                first.update(n.to_le_bytes());
                let hash: [u8; 32] = Sha256::digest(first.finalize()).into();
                if hash[31] == 0 && value(&hash) <= limit {
                    send(json!({"id": 3, "method": "mining.submit", "params":
                        [user, job[0], to_hex(&extra), job[7], format!("{n:08x}")]}))?;
                }
            }
            nonce += BATCH;
            let due = Duration::from_secs_f64(BATCH as f64 / hashes_per_second);
            std::thread::sleep(due.saturating_sub(began.elapsed()));
            let s = shared.lock().unwrap();
            if s.closed || s.serial != serial {
                break;
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let speed = args.get(2).and_then(|s| s.parse::<f64>().ok());
    let (Some(addr), Some(user), Some(speed)) =
        (args.first(), args.get(1), speed.filter(|s| *s > 0.0))
    else {
        eprintln!("usage : cpuminer IP:PORT ADRESSE.nom MH_PAR_SECONDE");
        std::process::exit(2)
    };
    loop {
        if let Err(e) = mine(addr, user, speed * 1e6) {
            eprintln!("mineur : {e} ; nouvel essai dans 10 s");
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}
