//! Vecteurs `tx_valid.json` / `tx_invalid.json` de Bitcoin Core 0.16 contre notre interpréteur.

use monnaie::script::*;
use monnaie::tx::{OutPoint, Transaction, TxIn, TxOut};
use serde_json::Value;
use std::collections::HashMap;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn op_byte(name: &str) -> Option<u8> {
    const NAMES: &[(&str, u8)] = &[
        ("0", 0),
        ("FALSE", 0),
        ("PUSHDATA1", 0x4c),
        ("PUSHDATA2", 0x4d),
        ("PUSHDATA4", 0x4e),
        ("1NEGATE", 0x4f),
        ("RESERVED", 0x50),
        ("TRUE", 0x51),
        ("NOP", 0x61),
        ("VER", 0x62),
        ("IF", 0x63),
        ("NOTIF", 0x64),
        ("VERIF", 0x65),
        ("VERNOTIF", 0x66),
        ("ELSE", 0x67),
        ("ENDIF", 0x68),
        ("VERIFY", 0x69),
        ("RETURN", 0x6a),
        ("TOALTSTACK", 0x6b),
        ("FROMALTSTACK", 0x6c),
        ("2DROP", 0x6d),
        ("2DUP", 0x6e),
        ("3DUP", 0x6f),
        ("2OVER", 0x70),
        ("2ROT", 0x71),
        ("2SWAP", 0x72),
        ("IFDUP", 0x73),
        ("DEPTH", 0x74),
        ("DROP", 0x75),
        ("DUP", 0x76),
        ("NIP", 0x77),
        ("OVER", 0x78),
        ("PICK", 0x79),
        ("ROLL", 0x7a),
        ("ROT", 0x7b),
        ("SWAP", 0x7c),
        ("TUCK", 0x7d),
        ("CAT", 0x7e),
        ("SUBSTR", 0x7f),
        ("LEFT", 0x80),
        ("RIGHT", 0x81),
        ("SIZE", 0x82),
        ("INVERT", 0x83),
        ("AND", 0x84),
        ("OR", 0x85),
        ("XOR", 0x86),
        ("EQUAL", 0x87),
        ("EQUALVERIFY", 0x88),
        ("RESERVED1", 0x89),
        ("RESERVED2", 0x8a),
        ("1ADD", 0x8b),
        ("1SUB", 0x8c),
        ("2MUL", 0x8d),
        ("2DIV", 0x8e),
        ("NEGATE", 0x8f),
        ("ABS", 0x90),
        ("NOT", 0x91),
        ("0NOTEQUAL", 0x92),
        ("ADD", 0x93),
        ("SUB", 0x94),
        ("MUL", 0x95),
        ("DIV", 0x96),
        ("MOD", 0x97),
        ("LSHIFT", 0x98),
        ("RSHIFT", 0x99),
        ("BOOLAND", 0x9a),
        ("BOOLOR", 0x9b),
        ("NUMEQUAL", 0x9c),
        ("NUMEQUALVERIFY", 0x9d),
        ("NUMNOTEQUAL", 0x9e),
        ("LESSTHAN", 0x9f),
        ("GREATERTHAN", 0xa0),
        ("LESSTHANOREQUAL", 0xa1),
        ("GREATERTHANOREQUAL", 0xa2),
        ("MIN", 0xa3),
        ("MAX", 0xa4),
        ("WITHIN", 0xa5),
        ("RIPEMD160", 0xa6),
        ("SHA1", 0xa7),
        ("SHA256", 0xa8),
        ("HASH160", 0xa9),
        ("HASH256", 0xaa),
        ("CODESEPARATOR", 0xab),
        ("CHECKSIG", 0xac),
        ("CHECKSIGVERIFY", 0xad),
        ("CHECKMULTISIG", 0xae),
        ("CHECKMULTISIGVERIFY", 0xaf),
        ("NOP1", 0xb0),
        ("CHECKLOCKTIMEVERIFY", 0xb1),
        ("CHECKSEQUENCEVERIFY", 0xb2),
        ("NOP4", 0xb3),
        ("NOP5", 0xb4),
        ("NOP6", 0xb5),
        ("NOP7", 0xb6),
        ("NOP8", 0xb7),
        ("NOP9", 0xb8),
        ("NOP10", 0xb9),
    ];
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

fn push(d: &[u8]) -> Vec<u8> {
    let mut r = vec![];
    match d.len() {
        n if n < 0x4c => r.push(n as u8),
        n if n <= 0xff => r.extend([0x4c, n as u8]),
        n => {
            r.push(0x4d);
            r.extend((n as u16).to_le_bytes());
        }
    }
    r.extend(d);
    r
}

/// Assembleur du format de test de Bitcoin Core (`ParseScript`).
fn asm(s: &str) -> Vec<u8> {
    let mut out = vec![];
    for w in s.split_whitespace() {
        if let Ok(n) = w.parse::<i64>() {
            if n == -1 || (1..=16).contains(&n) {
                out.push(if n == -1 { 0x4f } else { 0x50 + n as u8 });
            } else if n == 0 {
                out.push(0);
            } else {
                let mut a = n.unsigned_abs();
                let mut v = vec![];
                while a > 0 {
                    v.push((a & 0xff) as u8);
                    a >>= 8;
                }
                if v[v.len() - 1] & 0x80 != 0 {
                    v.push(if n < 0 { 0x80 } else { 0 });
                } else if n < 0 {
                    let l = v.len() - 1;
                    v[l] |= 0x80;
                }
                out.extend(push(&v));
            }
        } else if let Some(h) = w.strip_prefix("0x") {
            out.extend(unhex(h));
        } else if w.len() >= 2 && w.starts_with('\'') && w.ends_with('\'') {
            out.extend(push(&w.as_bytes()[1..w.len() - 1]));
        } else {
            let name = w.strip_prefix("OP_").unwrap_or(w);
            out.push(op_byte(name).unwrap_or_else(|| panic!("opcode inconnu {w}")));
        }
    }
    out
}

fn parse_flags(s: &str) -> Option<u32> {
    let mut f = 0;
    for n in s.split(',').filter(|x| !x.is_empty()) {
        f |= match n {
            "NONE" => 0,
            "P2SH" => P2SH,
            "STRICTENC" => STRICTENC,
            "DERSIG" => DERSIG,
            "LOW_S" => LOW_S,
            "NULLDUMMY" => NULLDUMMY,
            "SIGPUSHONLY" => SIGPUSHONLY,
            "MINIMALDATA" => MINIMALDATA,
            "DISCOURAGE_UPGRADABLE_NOPS" => DISCOURAGE_NOPS,
            "CLEANSTACK" => CLEANSTACK,
            "CHECKLOCKTIMEVERIFY" => CLTV,
            "CHECKSEQUENCEVERIFY" => CSV,
            "WITNESS" => WITNESS,
            "DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM" => DISCOURAGE_WITNESS_PROGRAM,
            "MINIMALIF" => MINIMALIF,
            "NULLFAIL" => NULLFAIL,
            "WITNESS_PUBKEYTYPE" => WITNESS_PUBKEYTYPE,
            "BADTX" => return None,
            _ => return None, // flag d'une version plus récente : vecteur ignoré
        };
    }
    Some(f)
}

/// Exécute un fichier de vecteurs ; renvoie (exécutés, ignorés).
fn run(file: &str, valid: bool) -> (usize, usize) {
    let json: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let (mut ran, mut skipped) = (0, 0);
    for t in json.as_array().unwrap() {
        let t = t.as_array().unwrap();
        if t.len() != 3 || !t[0].is_array() {
            continue; // commentaire
        }
        let mut prevs: HashMap<([u8; 32], u32), (Vec<u8>, i64)> = HashMap::new();
        for p in t[0].as_array().unwrap() {
            let p = p.as_array().unwrap();
            let mut txid = [0u8; 32];
            let h = unhex(p[0].as_str().unwrap());
            txid.iter_mut()
                .zip(h.iter().rev())
                .for_each(|(a, b)| *a = *b);
            let vout = p[1].as_i64().unwrap() as u32;
            let amount = p.get(3).and_then(|a| a.as_i64()).unwrap_or(0);
            prevs.insert((txid, vout), (asm(p[2].as_str().unwrap()), amount));
        }
        let Some(flags) = parse_flags(t[2].as_str().unwrap()) else {
            skipped += 1; // BADTX ou flag inconnu
            continue;
        };
        let tx = match Transaction::from_bytes(&unhex(t[1].as_str().unwrap())) {
            Ok(tx) => tx,
            Err(_) => {
                assert!(!valid, "tx_valid illisible : {t:?}");
                ran += 1;
                continue;
            }
        };
        let ctx_free = monnaie::utxo::check_transaction(&tx).is_ok();
        let check = |fl: u32| -> bool {
            ctx_free
                && (0..tx.inputs.len()).all(|i| {
                    let key = (tx.inputs[i].prevout.txid, tx.inputs[i].prevout.vout);
                    let (spk, amount) = prevs.get(&key).expect("prevout manquant");
                    verify_input(&tx, i, spk, *amount, fl).is_ok()
                })
        };
        if valid {
            // Le champ liste les flags à appliquer.
            assert!(check(flags), "tx_valid rejetée : {}", t[1]);
        } else {
            assert!(
                !check(flags),
                "tx_invalid acceptée (flags {flags:#x}) : {}",
                t[1]
            );
        }
        ran += 1;
    }
    (ran, skipped)
}

#[test]
fn bitcoin_core_tx_valid() {
    let (ran, skipped) = run("tests/data/tx_valid.json", true);
    eprintln!("tx_valid : {ran} vecteurs, {skipped} ignorés");
    assert!(ran > 100);
}

#[test]
fn bitcoin_core_tx_invalid() {
    let (ran, skipped) = run("tests/data/tx_invalid.json", false);
    eprintln!("tx_invalid : {ran} vecteurs, {skipped} ignorés");
    assert!(ran > 50);
}

#[test]
fn bitcoin_core_script_tests() {
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string("tests/data/script_tests.json").unwrap())
            .unwrap();
    let (mut ran, mut skipped) = (0, 0);
    for entry in json.as_array().unwrap() {
        let arr = entry.as_array().unwrap();
        if arr.len() < 4 {
            continue;
        }
        let (wit, amount, sig_idx) = if arr[0].is_array() {
            if arr.len() < 5 {
                continue;
            }
            let w_arr = arr[0].as_array().unwrap();
            let amount_btc = w_arr.last().unwrap().as_f64().unwrap();
            let amount = (amount_btc * 100_000_000.0).round() as i64;
            let wit: Vec<Vec<u8>> = w_arr[..w_arr.len() - 1]
                .iter()
                .map(|v| unhex(v.as_str().unwrap()))
                .collect();
            (wit, amount, 1usize)
        } else {
            (vec![], 0i64, 0usize)
        };
        let Some(sig_str) = arr[sig_idx].as_str() else {
            continue;
        };
        let Some(spk_str) = arr[sig_idx + 1].as_str() else {
            continue;
        };
        let Some(flag_str) = arr[sig_idx + 2].as_str() else {
            continue;
        };
        let Some(exp_str) = arr[sig_idx + 3].as_str() else {
            continue;
        };
        let Some(flags) = parse_flags(flag_str) else {
            skipped += 1;
            continue;
        };

        let script_sig = asm(sig_str);
        let script_pubkey = asm(spk_str);
        let credit_tx = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [0u8; 32],
                    vout: 0xffff_ffff,
                },
                script_sig: vec![0x00, 0x00],
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: amount,
                script_pubkey: script_pubkey.clone(),
            }],
            witnesses: vec![],
            lock_time: 0,
        };
        let witnesses = if wit.is_empty() { vec![] } else { vec![wit] };
        let spend_tx = Transaction {
            version: 1,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: credit_tx.txid(),
                    vout: 0,
                },
                script_sig,
                sequence: 0xffff_ffff,
            }],
            outputs: vec![TxOut {
                value: amount,
                script_pubkey: vec![],
            }],
            witnesses,
            lock_time: 0,
        };
        let res = verify_input(&spend_tx, 0, &script_pubkey, amount, flags);
        let expected_ok = exp_str == "OK";
        assert_eq!(
            res.is_ok(),
            expected_ok,
            "script_tests mismatch: sig={sig_str:?} spk={spk_str:?} flags={flag_str:?} expected={exp_str:?} got={res:?}"
        );
        ran += 1;
    }
    eprintln!("script_tests : {ran} vecteurs, {skipped} ignorés");
    assert!(ran > 1000);
}
