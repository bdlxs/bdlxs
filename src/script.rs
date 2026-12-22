//! Interpréteur de script (port de `interpreter.cpp` de Bitcoin Core 0.16) : scripts hérités,
//! P2SH, segwit v0 (P2WPKH / P2WSH), CLTV / CSV, sighash hérité et BIP143.

use crate::header::{sha256d, Hash256};
use crate::message::put_varint;
use crate::tx::Transaction;
use ripemd::Ripemd160;
use secp256k1::{ecdsa::Signature, Message, PublicKey, Secp256k1};
use sha1::Sha1;
use sha2::{Digest, Sha256};

pub const P2SH: u32 = 1 << 0;
pub const STRICTENC: u32 = 1 << 1;
pub const DERSIG: u32 = 1 << 2;
pub const LOW_S: u32 = 1 << 3;
pub const NULLDUMMY: u32 = 1 << 4;
pub const SIGPUSHONLY: u32 = 1 << 5;
pub const MINIMALDATA: u32 = 1 << 6;
pub const DISCOURAGE_NOPS: u32 = 1 << 7;
pub const CLEANSTACK: u32 = 1 << 8;
pub const CLTV: u32 = 1 << 9;
pub const CSV: u32 = 1 << 10;
pub const WITNESS: u32 = 1 << 11;
pub const DISCOURAGE_WITNESS_PROGRAM: u32 = 1 << 12;
pub const MINIMALIF: u32 = 1 << 13;
pub const NULLFAIL: u32 = 1 << 14;
pub const WITNESS_PUBKEYTYPE: u32 = 1 << 15;
pub const ALL_FLAGS: u32 = (1 << 16) - 1;
/// Règles de consensus actives dès le genesis (BIP16, 66, 65, 112, segwit, NULLDUMMY).
pub const CONSENSUS_FLAGS: u32 = P2SH | DERSIG | CLTV | CSV | WITNESS | NULLDUMMY;

pub type ScriptResult<T> = Result<T, &'static str>;

const MAX_SCRIPT_SIZE: usize = 10_000;
const MAX_ELEM: usize = 520;
const MAX_OPS: usize = 201;
const MAX_STACK: usize = 1000;
const MAX_PUBKEYS: i64 = 20;
const LOCKTIME_THRESHOLD: i64 = 500_000_000;
const SEQ_DISABLE: u32 = 1 << 31;
const SEQ_TYPE: u32 = 1 << 22;
const SEQ_MASK: i64 = 0x0000_ffff;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sv {
    Base,
    Witness,
}

pub struct Ctx<'a> {
    pub tx: &'a Transaction,
    pub n_in: usize,
    pub amount: i64,
}

// ---- nombres de script et booléens ------------------------------------------------------------

fn cast_bool(v: &[u8]) -> bool {
    for (i, b) in v.iter().enumerate() {
        if *b != 0 {
            return !(i == v.len() - 1 && *b == 0x80);
        }
    }
    false
}

fn num(v: &[u8], minimal: bool, max: usize) -> ScriptResult<i64> {
    if v.len() > max {
        return Err("SCRIPTNUM_OVERFLOW");
    }
    if minimal
        && !v.is_empty()
        && v[v.len() - 1] & 0x7f == 0
        && (v.len() <= 1 || v[v.len() - 2] & 0x80 == 0)
    {
        return Err("SCRIPTNUM_NONMINIMAL");
    }
    if v.is_empty() {
        return Ok(0);
    }
    let mut r: i64 = 0;
    for (i, b) in v.iter().enumerate() {
        r |= (*b as i64) << (8 * i);
    }
    if v[v.len() - 1] & 0x80 != 0 {
        r &= !(0x80i64 << (8 * (v.len() - 1)));
        return Ok(-r);
    }
    Ok(r)
}

fn enc(n: i64) -> Vec<u8> {
    if n == 0 {
        return vec![];
    }
    let neg = n < 0;
    let mut a = n.unsigned_abs();
    let mut r = vec![];
    while a > 0 {
        r.push((a & 0xff) as u8);
        a >>= 8;
    }
    if r[r.len() - 1] & 0x80 != 0 {
        r.push(if neg { 0x80 } else { 0 });
    } else if neg {
        let l = r.len() - 1;
        r[l] |= 0x80;
    }
    r
}

fn hash160(d: &[u8]) -> Vec<u8> {
    Ripemd160::digest(Sha256::digest(d)).to_vec()
}

// ---- lecture des opcodes -----------------------------------------------------------------------

/// Lit l'opcode en `*pc` ; renvoie (opcode, données poussées éventuelles).
fn next_op<'a>(s: &'a [u8], pc: &mut usize) -> ScriptResult<(u8, &'a [u8])> {
    let op = *s.get(*pc).ok_or("BAD_OPCODE")?;
    *pc += 1;
    if op > 0x4e {
        return Ok((op, &[]));
    }
    let n = match op {
        0x00 => 0,
        0x01..=0x4b => op as usize,
        0x4c | 0x4d | 0x4e => {
            let w = 1usize << (op - 0x4c);
            let w = if op == 0x4e { 4 } else { w };
            let b = s.get(*pc..*pc + w).ok_or("BAD_OPCODE")?;
            *pc += w;
            b.iter().rev().fold(0usize, |a, x| (a << 8) | *x as usize)
        }
        _ => unreachable!(),
    };
    let end = pc
        .checked_add(n)
        .filter(|e| *e <= s.len())
        .ok_or("BAD_OPCODE")?;
    let d = &s[*pc..end];
    *pc = end;
    Ok((op, d))
}

fn is_push_only(s: &[u8]) -> bool {
    let mut pc = 0;
    while pc < s.len() {
        match next_op(s, &mut pc) {
            Ok((op, _)) if op <= 0x60 => {}
            _ => return false,
        }
    }
    true
}

fn minimal_push(op: u8, d: &[u8]) -> bool {
    match d.len() {
        0 => op == 0x00,
        1 if (1..=16).contains(&d[0]) => op == 0x50 + d[0],
        1 if d[0] == 0x81 => op == 0x4f,
        n if n <= 75 => op as usize == n,
        n if n <= 255 => op == 0x4c,
        n if n <= 65535 => op == 0x4d,
        _ => true,
    }
}

fn push_data(d: &[u8]) -> Vec<u8> {
    let mut r = vec![];
    match d.len() {
        n if n < 0x4c => r.push(n as u8),
        n if n <= 0xff => r.extend([0x4c, n as u8]),
        n if n <= 0xffff => {
            r.push(0x4d);
            r.extend((n as u16).to_le_bytes());
        }
        n => {
            r.push(0x4e);
            r.extend((n as u32).to_le_bytes());
        }
    }
    r.extend(d);
    r
}

/// `FindAndDelete` : retire toutes les occurrences de `needle` alignées sur des opcodes.
fn find_and_delete(script: &[u8], needle: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return script.to_vec();
    }
    let mut out = vec![];
    let mut pc = 0;
    let mut copied = 0;
    loop {
        out.extend(&script[copied..pc]);
        copied = pc;
        while script[pc..].starts_with(needle) {
            pc += needle.len();
            copied = pc;
        }
        if pc >= script.len() || next_op(script, &mut pc).is_err() {
            break;
        }
    }
    out.extend(&script[copied.min(script.len())..]);
    out
}

// ---- sighash -----------------------------------------------------------------------------------

fn sighash_legacy(ctx: &Ctx, code: &[u8], ht: u32) -> Hash256 {
    let tx = ctx.tx;
    let one = {
        let mut h = [0u8; 32];
        h[0] = 1;
        h
    };
    let base = ht & 0x1f;
    if ctx.n_in >= tx.inputs.len() || (base == 3 && ctx.n_in >= tx.outputs.len()) {
        return one;
    }
    let acp = ht & 0x80 != 0;
    let mut b = tx.version.to_le_bytes().to_vec();
    let ins: Vec<usize> = if acp {
        vec![ctx.n_in]
    } else {
        (0..tx.inputs.len()).collect()
    };
    put_varint(&mut b, ins.len() as u64);
    for i in ins {
        let inp = &tx.inputs[i];
        b.extend(inp.prevout.txid);
        b.extend(inp.prevout.vout.to_le_bytes());
        if i == ctx.n_in {
            // scriptCode sans OP_CODESEPARATOR
            let mut sc: Vec<u8> = vec![];
            let mut pc = 0;
            while pc < code.len() {
                let st = pc;
                let (op, _) = next_op(code, &mut pc).unwrap_or((0xff, &[]));
                if op != 0xab {
                    sc.extend(&code[st..pc]);
                }
            }
            put_varint(&mut b, sc.len() as u64);
            b.extend(sc);
        } else {
            b.push(0);
        }
        let seq = if i != ctx.n_in && (base == 2 || base == 3) {
            0
        } else {
            inp.sequence
        };
        b.extend(seq.to_le_bytes());
    }
    let outs: Vec<usize> = match base {
        2 => vec![],
        3 => (0..=ctx.n_in).collect(),
        _ => (0..tx.outputs.len()).collect(),
    };
    put_varint(&mut b, outs.len() as u64);
    for i in outs {
        if base == 3 && i != ctx.n_in {
            b.extend((-1i64).to_le_bytes());
            b.push(0);
        } else {
            b.extend(tx.outputs[i].value.to_le_bytes());
            put_varint(&mut b, tx.outputs[i].script_pubkey.len() as u64);
            b.extend(&tx.outputs[i].script_pubkey);
        }
    }
    b.extend(tx.lock_time.to_le_bytes());
    b.extend(ht.to_le_bytes());
    sha256d(&b)
}

/// Hash de signature BIP143 (segwit v0) de l'entrée `input`.
pub fn sighash_v0(
    tx: &Transaction,
    input: usize,
    script_code: &[u8],
    amount: i64,
    hash_type: u32,
) -> Hash256 {
    sighash_v0_ctx(
        &Ctx {
            tx,
            n_in: input,
            amount,
        },
        script_code,
        hash_type,
    )
}

fn sighash_v0_ctx(ctx: &Ctx, code: &[u8], ht: u32) -> Hash256 {
    let tx = ctx.tx;
    let base = ht & 0x1f;
    let acp = ht & 0x80 != 0;
    let zero = [0u8; 32];
    let hash_prevouts = if acp {
        zero
    } else {
        let mut b = vec![];
        for i in &tx.inputs {
            b.extend(i.prevout.txid);
            b.extend(i.prevout.vout.to_le_bytes());
        }
        sha256d(&b)
    };
    let hash_seq = if acp || base == 2 || base == 3 {
        zero
    } else {
        sha256d(
            &tx.inputs
                .iter()
                .flat_map(|i| i.sequence.to_le_bytes())
                .collect::<Vec<u8>>(),
        )
    };
    let ser_out = |o: &crate::tx::TxOut| {
        let mut b = o.value.to_le_bytes().to_vec();
        put_varint(&mut b, o.script_pubkey.len() as u64);
        b.extend(&o.script_pubkey);
        b
    };
    let hash_outs = if base != 2 && base != 3 {
        sha256d(&tx.outputs.iter().flat_map(ser_out).collect::<Vec<u8>>())
    } else if base == 3 && ctx.n_in < tx.outputs.len() {
        sha256d(&ser_out(&tx.outputs[ctx.n_in]))
    } else {
        zero
    };
    let inp = &tx.inputs[ctx.n_in];
    let mut b = tx.version.to_le_bytes().to_vec();
    b.extend(hash_prevouts);
    b.extend(hash_seq);
    b.extend(inp.prevout.txid);
    b.extend(inp.prevout.vout.to_le_bytes());
    put_varint(&mut b, code.len() as u64);
    b.extend(code);
    b.extend(ctx.amount.to_le_bytes());
    b.extend(inp.sequence.to_le_bytes());
    b.extend(hash_outs);
    b.extend(tx.lock_time.to_le_bytes());
    b.extend(ht.to_le_bytes());
    sha256d(&b)
}

// ---- contrôles d'encodage ----------------------------------------------------------------------

fn valid_der(s: &[u8]) -> bool {
    if s.len() < 9 || s.len() > 73 || s[0] != 0x30 || s[1] as usize != s.len() - 3 {
        return false;
    }
    let lr = s[3] as usize;
    if 5 + lr >= s.len() {
        return false;
    }
    let ls = s[5 + lr] as usize;
    if lr + ls + 7 != s.len() || s[2] != 0x02 || lr == 0 || s[4] & 0x80 != 0 {
        return false;
    }
    if lr > 1 && s[4] == 0 && s[5] & 0x80 == 0 {
        return false;
    }
    if s[lr + 4] != 0x02 || ls == 0 || s[lr + 6] & 0x80 != 0 {
        return false;
    }
    !(ls > 1 && s[lr + 6] == 0 && s[lr + 7] & 0x80 == 0)
}

fn check_sig_enc(sig: &[u8], flags: u32) -> ScriptResult<()> {
    if sig.is_empty() {
        return Ok(());
    }
    if flags & (DERSIG | LOW_S | STRICTENC) != 0 && !valid_der(sig) {
        return Err("SIG_DER");
    }
    if flags & LOW_S != 0 {
        let der = &sig[..sig.len() - 1];
        let s = Signature::from_der_lax(der).map_err(|_| "SIG_DER")?;
        let mut n = s;
        n.normalize_s();
        if n != s {
            return Err("SIG_HIGH_S");
        }
    }
    if flags & STRICTENC != 0 && !(1..=3).contains(&(sig[sig.len() - 1] & !0x80)) {
        return Err("SIG_HASHTYPE");
    }
    Ok(())
}

fn check_pubkey_enc(pk: &[u8], flags: u32, sv: Sv) -> ScriptResult<()> {
    let compressed = pk.len() == 33 && (pk[0] == 2 || pk[0] == 3);
    let uncompressed = pk.len() == 65 && pk[0] == 4;
    if flags & STRICTENC != 0 && !compressed && !uncompressed {
        return Err("PUBKEYTYPE");
    }
    if flags & WITNESS_PUBKEYTYPE != 0 && sv == Sv::Witness && !compressed {
        return Err("WITNESS_PUBKEYTYPE");
    }
    Ok(())
}

fn verify_sig(sig: &[u8], pk: &[u8], code: &[u8], ctx: &Ctx, sv: Sv) -> bool {
    let Some((ht, der)) = sig.split_last() else {
        return false;
    };
    let Ok(pk) = PublicKey::from_slice(pk) else {
        return false;
    };
    let Ok(mut s) = Signature::from_der_lax(der) else {
        return false;
    };
    s.normalize_s();
    let h = if sv == Sv::Witness {
        sighash_v0_ctx(ctx, code, *ht as u32)
    } else {
        sighash_legacy(ctx, code, *ht as u32)
    };
    let Ok(m) = Message::from_slice(&h) else {
        return false;
    };
    Secp256k1::verification_only()
        .verify_ecdsa(&m, &s, &pk)
        .is_ok()
}

fn check_locktime(ctx: &Ctx, n: i64) -> bool {
    let lt = ctx.tx.lock_time as i64;
    if (lt < LOCKTIME_THRESHOLD) != (n < LOCKTIME_THRESHOLD) || n > lt {
        return false;
    }
    ctx.tx.inputs[ctx.n_in].sequence != 0xffff_ffff
}

fn check_sequence(ctx: &Ctx, n: i64) -> bool {
    let seq = ctx.tx.inputs[ctx.n_in].sequence;
    if (ctx.tx.version as u32) < 2 || seq & SEQ_DISABLE != 0 {
        return false;
    }
    let mask = SEQ_TYPE as i64 | SEQ_MASK;
    let (tx_s, n_s) = (seq as i64 & mask, n & mask);
    if (tx_s < SEQ_TYPE as i64) != (n_s < SEQ_TYPE as i64) {
        return false;
    }
    n_s <= tx_s
}

// ---- évaluation --------------------------------------------------------------------------------

fn eval(st: &mut Vec<Vec<u8>>, script: &[u8], flags: u32, ctx: &Ctx, sv: Sv) -> ScriptResult<()> {
    if script.len() > MAX_SCRIPT_SIZE {
        return Err("SCRIPT_SIZE");
    }
    let mut alt: Vec<Vec<u8>> = vec![];
    let mut vf: Vec<bool> = vec![];
    let mut ops = 0usize;
    let mut pc = 0usize;
    let mut begin = 0usize;
    let minimal = flags & MINIMALDATA != 0;

    macro_rules! top {
        ($i:expr) => {{
            let l = st.len();
            if l < $i {
                return Err("INVALID_STACK_OPERATION");
            }
            l - $i
        }};
    }
    macro_rules! pop {
        () => {
            st.pop().ok_or("INVALID_STACK_OPERATION")?
        };
    }

    while pc < script.len() {
        let exec = !vf.contains(&false);
        let (op, data) = next_op(script, &mut pc)?;
        if data.len() > MAX_ELEM {
            return Err("PUSH_SIZE");
        }
        if op > 0x60 {
            ops += 1;
            if ops > MAX_OPS {
                return Err("OP_COUNT");
            }
        }
        if matches!(op, 0x7e | 0x7f | 0x80 | 0x81 | 0x83..=0x86 | 0x8d | 0x8e | 0x95..=0x99) {
            return Err("DISABLED_OPCODE");
        }
        if exec && op <= 0x4e {
            if minimal && !minimal_push(op, data) {
                return Err("MINIMALDATA");
            }
            st.push(data.to_vec());
        } else if exec || (0x63..=0x68).contains(&op) {
            match op {
                0x4f => st.push(vec![0x81]),
                0x51..=0x60 => st.push(vec![op - 0x50]),
                0x61 => {}
                0x63 | 0x64 => {
                    let mut v = false;
                    if exec {
                        let x = pop!();
                        if sv == Sv::Witness
                            && flags & MINIMALIF != 0
                            && !(x.is_empty() || x == [1])
                        {
                            return Err("MINIMALIF");
                        }
                        v = cast_bool(&x) == (op == 0x63);
                    }
                    vf.push(v);
                }
                0x67 => {
                    let l = vf.last_mut().ok_or("UNBALANCED_CONDITIONAL")?;
                    *l = !*l;
                }
                0x68 => {
                    vf.pop().ok_or("UNBALANCED_CONDITIONAL")?;
                }
                0x69 => {
                    if !cast_bool(&pop!()) {
                        return Err("VERIFY");
                    }
                }
                0x6a => return Err("OP_RETURN"),
                0x6b => alt.push(pop!()),
                0x6c => st.push(alt.pop().ok_or("INVALID_ALTSTACK_OPERATION")?),
                0x6d => {
                    let _ = top!(2);
                    st.truncate(st.len() - 2);
                }
                0x6e => {
                    let i = top!(2);
                    st.extend_from_within(i..);
                }
                0x6f => {
                    let i = top!(3);
                    st.extend_from_within(i..);
                }
                0x70 => {
                    let i = top!(4);
                    st.extend_from_within(i..i + 2);
                }
                0x71 => {
                    let i = top!(6);
                    let v: Vec<_> = st.drain(i..i + 2).collect();
                    st.extend(v);
                }
                0x72 => {
                    let i = top!(4);
                    st.swap(i, i + 2);
                    st.swap(i + 1, i + 3);
                }
                0x73 => {
                    let i = top!(1);
                    if cast_bool(&st[i]) {
                        st.push(st[i].clone());
                    }
                }
                0x74 => st.push(enc(st.len() as i64)),
                0x75 => {
                    pop!();
                }
                0x76 => {
                    let i = top!(1);
                    st.push(st[i].clone());
                }
                0x77 => {
                    let i = top!(2);
                    st.remove(i);
                }
                0x78 => {
                    let i = top!(2);
                    st.push(st[i].clone());
                }
                0x79 | 0x7a => {
                    let n = num(&pop!(), minimal, 4)?;
                    if n < 0 || n as usize >= st.len() {
                        return Err("INVALID_STACK_OPERATION");
                    }
                    let i = st.len() - 1 - n as usize;
                    let v = if op == 0x7a {
                        st.remove(i)
                    } else {
                        st[i].clone()
                    };
                    st.push(v);
                }
                0x7b => {
                    let i = top!(3);
                    let v = st.remove(i);
                    st.push(v);
                }
                0x7c => {
                    let i = top!(2);
                    st.swap(i, i + 1);
                }
                0x7d => {
                    let i = top!(2);
                    st.insert(i, st[i + 1].clone());
                }
                0x82 => {
                    let i = top!(1);
                    st.push(enc(st[i].len() as i64));
                }
                0x87 | 0x88 => {
                    let (b, a) = (pop!(), pop!());
                    st.push(if a == b { vec![1] } else { vec![] });
                    if op == 0x88 {
                        if !cast_bool(&pop!()) {
                            return Err("EQUALVERIFY");
                        }
                    }
                }
                0x8b | 0x8c | 0x8f | 0x90 | 0x91 | 0x92 => {
                    let a = num(&pop!(), minimal, 4)?;
                    st.push(enc(match op {
                        0x8b => a + 1,
                        0x8c => a - 1,
                        0x8f => -a,
                        0x90 => a.abs(),
                        0x91 => (a == 0) as i64,
                        _ => (a != 0) as i64,
                    }));
                }
                0x93 | 0x94 | 0x9a..=0xa4 => {
                    let b = num(&pop!(), minimal, 4)?;
                    let a = num(&pop!(), minimal, 4)?;
                    st.push(enc(match op {
                        0x93 => a + b,
                        0x94 => a - b,
                        0x9a => (a != 0 && b != 0) as i64,
                        0x9b => (a != 0 || b != 0) as i64,
                        0x9c | 0x9d => (a == b) as i64,
                        0x9e => (a != b) as i64,
                        0x9f => (a < b) as i64,
                        0xa0 => (a > b) as i64,
                        0xa1 => (a <= b) as i64,
                        0xa2 => (a >= b) as i64,
                        0xa3 => a.min(b),
                        _ => a.max(b),
                    }));
                    if op == 0x9d && !cast_bool(&pop!()) {
                        return Err("NUMEQUALVERIFY");
                    }
                }
                0xa5 => {
                    let (c, b, a) = (
                        num(&pop!(), minimal, 4)?,
                        num(&pop!(), minimal, 4)?,
                        num(&pop!(), minimal, 4)?,
                    );
                    st.push(if b <= a && a < c { vec![1] } else { vec![] });
                }
                0xa6..=0xaa => {
                    let v = pop!();
                    st.push(match op {
                        0xa6 => Ripemd160::digest(&v).to_vec(),
                        0xa7 => Sha1::digest(&v).to_vec(),
                        0xa8 => Sha256::digest(&v).to_vec(),
                        0xa9 => hash160(&v),
                        _ => sha256d(&v).to_vec(),
                    });
                }
                0xab => begin = pc,
                0xac | 0xad => {
                    let (pk, sig) = (pop!(), pop!());
                    let mut code = script[begin..].to_vec();
                    if sv == Sv::Base {
                        code = find_and_delete(&code, &push_data(&sig));
                    }
                    check_sig_enc(&sig, flags)?;
                    check_pubkey_enc(&pk, flags, sv)?;
                    let ok = verify_sig(&sig, &pk, &code, ctx, sv);
                    if !ok && flags & NULLFAIL != 0 && !sig.is_empty() {
                        return Err("NULLFAIL");
                    }
                    st.push(if ok { vec![1] } else { vec![] });
                    if op == 0xad && !cast_bool(&pop!()) {
                        return Err("CHECKSIGVERIFY");
                    }
                }
                0xae | 0xaf => {
                    let n = num(&pop!(), minimal, 4)?;
                    if !(0..=MAX_PUBKEYS).contains(&n) {
                        return Err("PUBKEY_COUNT");
                    }
                    ops += n as usize;
                    if ops > MAX_OPS {
                        return Err("OP_COUNT");
                    }
                    let mut keys = vec![];
                    for _ in 0..n {
                        keys.push(pop!());
                    }
                    let m = num(&pop!(), minimal, 4)?;
                    if m < 0 || m > n {
                        return Err("SIG_COUNT");
                    }
                    let mut sigs = vec![];
                    for _ in 0..m {
                        sigs.push(pop!());
                    }
                    let dummy = pop!();
                    let mut code = script[begin..].to_vec();
                    if sv == Sv::Base {
                        for s in &sigs {
                            code = find_and_delete(&code, &push_data(s));
                        }
                    }
                    let (mut is, mut ik, mut ok) = (0usize, 0usize, true);
                    while ok && is < sigs.len() {
                        check_sig_enc(&sigs[is], flags)?;
                        check_pubkey_enc(&keys[ik], flags, sv)?;
                        if verify_sig(&sigs[is], &keys[ik], &code, ctx, sv) {
                            is += 1;
                        }
                        ik += 1;
                        if sigs.len() - is > keys.len() - ik {
                            ok = false;
                        }
                    }
                    if !ok && flags & NULLFAIL != 0 && sigs.iter().any(|s| !s.is_empty()) {
                        return Err("NULLFAIL");
                    }
                    if flags & NULLDUMMY != 0 && !dummy.is_empty() {
                        return Err("SIG_NULLDUMMY");
                    }
                    st.push(if ok { vec![1] } else { vec![] });
                    if op == 0xaf && !cast_bool(&pop!()) {
                        return Err("CHECKMULTISIGVERIFY");
                    }
                }
                0xb0 | 0xb3..=0xb9 => {
                    if flags & DISCOURAGE_NOPS != 0 {
                        return Err("DISCOURAGE_UPGRADABLE_NOPS");
                    }
                }
                0xb1 => {
                    if flags & CLTV == 0 {
                        if flags & DISCOURAGE_NOPS != 0 {
                            return Err("DISCOURAGE_UPGRADABLE_NOPS");
                        }
                    } else {
                        let i = top!(1);
                        let n = num(&st[i], minimal, 5)?;
                        if n < 0 {
                            return Err("NEGATIVE_LOCKTIME");
                        }
                        if !check_locktime(ctx, n) {
                            return Err("UNSATISFIED_LOCKTIME");
                        }
                    }
                }
                0xb2 => {
                    if flags & CSV == 0 {
                        if flags & DISCOURAGE_NOPS != 0 {
                            return Err("DISCOURAGE_UPGRADABLE_NOPS");
                        }
                    } else {
                        let i = top!(1);
                        let n = num(&st[i], minimal, 5)?;
                        if n < 0 {
                            return Err("NEGATIVE_LOCKTIME");
                        }
                        if n & SEQ_DISABLE as i64 == 0 && !check_sequence(ctx, n) {
                            return Err("UNSATISFIED_LOCKTIME");
                        }
                    }
                }
                _ => return Err("BAD_OPCODE"),
            }
        }
        if st.len() + alt.len() > MAX_STACK {
            return Err("STACK_SIZE");
        }
    }
    if !vf.is_empty() {
        return Err("UNBALANCED_CONDITIONAL");
    }
    Ok(())
}

// ---- vérification d'une entrée -----------------------------------------------------------------

fn witness_program(s: &[u8]) -> Option<(u8, &[u8])> {
    if s.len() < 4
        || s.len() > 42
        || (s[0] != 0 && !(0x51..=0x60).contains(&s[0]))
        || s[1] as usize + 2 != s.len()
    {
        return None;
    }
    Some((if s[0] == 0 { 0 } else { s[0] - 0x50 }, &s[2..]))
}

fn verify_witness(
    wit: &[Vec<u8>],
    ver: u8,
    prog: &[u8],
    flags: u32,
    ctx: &Ctx,
) -> ScriptResult<()> {
    let mut st: Vec<Vec<u8>>;
    let code: Vec<u8>;
    if ver == 0 {
        if prog.len() == 32 {
            let (script, rest) = wit.split_last().ok_or("WITNESS_PROGRAM_WITNESS_EMPTY")?;
            if Sha256::digest(script)[..] != *prog {
                return Err("WITNESS_PROGRAM_MISMATCH");
            }
            st = rest.to_vec();
            code = script.clone();
        } else if prog.len() == 20 {
            if wit.len() != 2 {
                return Err("WITNESS_PROGRAM_MISMATCH");
            }
            st = wit.to_vec();
            code = [&[0x76, 0xa9, 0x14][..], prog, &[0x88, 0xac]].concat();
        } else {
            return Err("WITNESS_PROGRAM_WRONG_LENGTH");
        }
    } else if flags & DISCOURAGE_WITNESS_PROGRAM != 0 {
        return Err("DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM");
    } else {
        return Ok(());
    }
    if st.iter().any(|e| e.len() > MAX_ELEM) {
        return Err("PUSH_SIZE");
    }
    eval(&mut st, &code, flags, ctx, Sv::Witness)?;
    if st.len() != 1 || !cast_bool(&st[0]) {
        return Err("EVAL_FALSE");
    }
    Ok(())
}

/// `VerifyScript` : vérifie l'entrée `ctx.n_in` contre le script de la sortie dépensée.
pub fn verify_script(
    script_sig: &[u8],
    spk: &[u8],
    wit: &[Vec<u8>],
    flags: u32,
    ctx: &Ctx,
) -> ScriptResult<()> {
    if flags & SIGPUSHONLY != 0 && !is_push_only(script_sig) {
        return Err("SIG_PUSHONLY");
    }
    let mut st = vec![];
    eval(&mut st, script_sig, flags, ctx, Sv::Base)?;
    let copy = if flags & P2SH != 0 {
        st.clone()
    } else {
        vec![]
    };
    eval(&mut st, spk, flags, ctx, Sv::Base)?;
    if st.last().map_or(true, |v| !cast_bool(v)) {
        return Err("EVAL_FALSE");
    }
    let mut had_witness = false;
    if flags & WITNESS != 0 {
        if let Some((ver, prog)) = witness_program(spk) {
            had_witness = true;
            if !script_sig.is_empty() {
                return Err("WITNESS_MALLEATED");
            }
            verify_witness(wit, ver, prog, flags, ctx)?;
            st.truncate(1);
        }
    }
    let is_p2sh = spk.len() == 23 && spk[0] == 0xa9 && spk[1] == 0x14 && spk[22] == 0x87;
    if flags & P2SH != 0 && is_p2sh {
        if !is_push_only(script_sig) {
            return Err("SIG_PUSHONLY");
        }
        st = copy;
        let redeem = st.pop().ok_or("EVAL_FALSE")?;
        eval(&mut st, &redeem, flags, ctx, Sv::Base)?;
        if st.last().map_or(true, |v| !cast_bool(v)) {
            return Err("EVAL_FALSE");
        }
        if flags & WITNESS != 0 {
            if let Some((ver, prog)) = witness_program(&redeem) {
                had_witness = true;
                if script_sig != push_data(&redeem) {
                    return Err("WITNESS_MALLEATED_P2SH");
                }
                verify_witness(wit, ver, prog, flags, ctx)?;
                st.truncate(1);
            }
        }
    }
    if flags & CLEANSTACK != 0 && st.len() != 1 {
        return Err("CLEANSTACK");
    }
    if flags & WITNESS != 0 && !had_witness && !wit.is_empty() {
        return Err("WITNESS_UNEXPECTED");
    }
    Ok(())
}

/// Vérifie l'entrée `n_in` de `tx` dépensant une sortie `(spk, amount)`.
pub fn verify_input(
    tx: &Transaction,
    n_in: usize,
    spk: &[u8],
    amount: i64,
    flags: u32,
) -> ScriptResult<()> {
    let empty: Vec<Vec<u8>> = vec![];
    let wit = tx.witnesses.get(n_in).unwrap_or(&empty);
    verify_script(
        &tx.inputs[n_in].script_sig,
        spk,
        wit,
        flags,
        &Ctx { tx, n_in, amount },
    )
}

fn is_p2sh_script(s: &[u8]) -> bool {
    s.len() == 23 && s[0] == 0xa9 && s[1] == 0x14 && s[22] == 0x87
}

fn decode_op_n_raw(op: u8) -> i64 {
    if op == 0x00 {
        return 0;
    }
    if (0x51..=0x60).contains(&op) {
        return (op - 0x50) as i64;
    }
    20
}

/// Compte les sigops dans un script brut (`CScript::GetSigOpCount(fAccurate)`).
pub fn count_legacy_sigops(script: &[u8], accurate: bool) -> i64 {
    let mut n: i64 = 0;
    let mut pc = 0usize;
    let mut last_op = 0xffu8;
    while pc < script.len() {
        let Ok((op, _)) = next_op(script, &mut pc) else {
            break;
        };
        if op == 0xac || op == 0xad {
            // OP_CHECKSIG / OP_CHECKSIGVERIFY
            n += 1;
        } else if op == 0xae || op == 0xaf {
            // OP_CHECKMULTISIG / OP_CHECKMULTISIGVERIFY
            if accurate && (0x51..=0x60).contains(&last_op) {
                n += decode_op_n_raw(last_op);
            } else {
                n += 20;
            }
        }
        last_op = op;
    }
    n
}

/// Compte les sigops P2SH du `redeemScript` (dernier push du `script_sig`).
pub fn count_p2sh_sigops(script_sig: &[u8]) -> i64 {
    let mut pc = 0usize;
    let mut last_data: &[u8] = &[];
    while pc < script_sig.len() {
        let Ok((op, data)) = next_op(script_sig, &mut pc) else {
            return 0;
        };
        if op > 0x60 {
            return 0; // pas push-only
        }
        last_data = data;
    }
    if last_data.is_empty() {
        return 0;
    }
    count_legacy_sigops(last_data, true)
}

/// Compte les sigops witness d'une entrée (`WitnessSigOps`).
pub fn witness_sigops(ver: u8, prog: &[u8], wit: &[Vec<u8>]) -> i64 {
    if ver == 0 {
        if prog.len() == 20 {
            return 1;
        }
        if prog.len() == 32 && !wit.is_empty() {
            return count_legacy_sigops(wit.last().unwrap(), true);
        }
    }
    0
}

/// Coût total en sigops d'une transaction (`GetTransactionSigOpCost`).
pub fn tx_sigop_cost<'a>(
    tx: &Transaction,
    mut prev_script: impl FnMut(&crate::tx::OutPoint) -> Option<&'a [u8]>,
    check_p2sh: bool,
    check_witness: bool,
) -> i64 {
    let scale = crate::params::WITNESS_SCALE_FACTOR as i64;
    let mut cost: i64 = 0;
    for inp in &tx.inputs {
        cost += count_legacy_sigops(&inp.script_sig, false) * scale;
    }
    for out in &tx.outputs {
        cost += count_legacy_sigops(&out.script_pubkey, false) * scale;
    }
    if tx.is_coinbase() {
        return cost;
    }
    for (idx, inp) in tx.inputs.iter().enumerate() {
        let Some(spk) = prev_script(&inp.prevout) else {
            continue;
        };
        if check_p2sh && is_p2sh_script(spk) {
            cost += count_p2sh_sigops(&inp.script_sig) * scale;
        }
        if check_witness {
            let empty: Vec<Vec<u8>> = vec![];
            let wit = tx.witnesses.get(idx).unwrap_or(&empty);
            if let Some((ver, prog)) = witness_program(spk) {
                cost += witness_sigops(ver, prog, wit);
            } else if is_p2sh_script(spk) {
                // P2SH-wrapped witness: dernier push du script_sig est le redeemScript.
                let mut pc = 0usize;
                let mut last_data: &[u8] = &[];
                let mut push_only = true;
                while pc < inp.script_sig.len() {
                    if let Ok((op, data)) = next_op(&inp.script_sig, &mut pc) {
                        if op > 0x60 {
                            push_only = false;
                            break;
                        }
                        last_data = data;
                    } else {
                        push_only = false;
                        break;
                    }
                }
                if push_only {
                    if let Some((ver, prog)) = witness_program(last_data) {
                        cost += witness_sigops(ver, prog, wit);
                    }
                }
            }
        }
    }
    cost
}
