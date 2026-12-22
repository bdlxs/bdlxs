//! Règles de consensus Hive (abeilles, BCT, bounty, preuve Hive) et récompense exacte LCC.

use crate::block::Block;
use crate::header::{internal_to_hex, sha256d, Hash256};
use crate::message::put_varint;
use crate::params;
use crate::pow::{bip9_active, minotaur_hash, next_hive_work_required, HeaderHistory, U256};
use crate::tx::{OutPoint, Transaction};
use crate::utxo::{Coin, CoinMap};
use ripemd::Ripemd160;
use secp256k1::ecdsa::{RecoverableSignature, RecoveryId};
use secp256k1::{Message, Secp256k1};
use sha2::{Digest, Sha256};

const OP_RETURN: u8 = 0x6a;
const OP_BEE: u8 = 0x79; // OP_RESERVED / custom OP_BEE (0x79 in LCC script.h)
const OP_TRUE: u8 = 0x51;

/// Récompense maximale autorisée pour la coinbase (`GetBlockSubsidy` + ajustement MinotaurX + frais).
pub fn exact_block_reward(height: u32, is_hive: bool, minotaurx_enabled: bool, fees: i64) -> i64 {
    let mut reward = params::block_subsidy(height);
    if minotaurx_enabled {
        if is_hive {
            reward += reward >> 1;
        } else {
            reward >>= 1;
        }
    }
    reward + fees
}

/// Coût d'une abeille à la hauteur `height` (`GetBeeCost`).
pub fn bee_cost(height: u32) -> i64 {
    if height >= params::TOTAL_MONEY_SUPPLY_HEIGHT {
        return params::MIN_BEE_COST;
    }
    let reward = params::block_subsidy(height);
    let cost = reward / params::BEE_COST_FACTOR;
    cost.max(params::MIN_BEE_COST)
}

/// Décode une adresse Base58Check en `(version, hash160)`.
pub fn decode_base58check(addr: &str) -> Option<(u8, [u8; 20])> {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut bytes = vec![0u8; 25];
    for ch in addr.bytes() {
        let mut carry = ALPHABET.iter().position(|&c| c == ch)? as u32;
        for b in bytes.iter_mut().rev() {
            carry += (*b as u32) * 58;
            *b = (carry & 0xff) as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return None;
        }
    }
    let check = sha256d(&bytes[..21]);
    if check[..4] != bytes[21..25] {
        return None;
    }
    let mut h160 = [0u8; 20];
    h160.copy_from_slice(&bytes[1..21]);
    Some((bytes[0], h160))
}

/// Script P2PKH pour un `hash160`.
pub fn p2pkh_script(hash160: &[u8; 20]) -> Vec<u8> {
    let mut s = Vec::with_capacity(25);
    s.push(0x76); // OP_DUP
    s.push(0xa9); // OP_HASH160
    s.push(20);
    s.extend_from_slice(hash160);
    s.push(0x88); // OP_EQUALVERIFY
    s.push(0xac); // OP_CHECKSIG
    s
}

/// Convertit une adresse Litecoin Cash en script de sortie (Base58Check ou SegWit Bech32 v0).
/// Les seules formes SegWit prises en charge sont P2WPKH et P2WSH, comme dans l'ancien CLI.
pub fn payout_script_from_address(addr: &str) -> Result<Vec<u8>, String> {
    if addr
        .to_ascii_lowercase()
        .starts_with(&format!("{}1", params::BECH32_HRP))
    {
        return bech32_v0_script(addr, params::BECH32_HRP);
    }
    let (ver, h160) = decode_base58check(addr)
        .ok_or_else(|| "adresse invalide (Base58Check attendu, pas bech32)".to_string())?;
    if ver == params::PUBKEY_ADDRESS_PREFIX {
        Ok(p2pkh_script(&h160))
    } else if ver == params::SCRIPT_ADDRESS_PREFIX || ver == params::SCRIPT_ADDRESS2_PREFIX {
        let mut script = vec![0xa9, 20];
        script.extend_from_slice(&h160);
        script.push(0x87);
        Ok(script)
    } else {
        Err(format!(
            "préfixe d'adresse {ver} inconnu pour Litecoin Cash"
        ))
    }
}

fn bech32_v0_script(addr: &str, hrp: &str) -> Result<Vec<u8>, String> {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    const GEN: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let lower = addr.to_ascii_lowercase();
    if addr != lower && addr != addr.to_ascii_uppercase() {
        return Err("bech32 : casse mélangée".into());
    }
    if lower.len() > 90 {
        return Err("bech32 : adresse trop longue".into());
    }
    let sep = lower.rfind('1').ok_or("bech32 : séparateur absent")?;
    let (h, data) = (&lower[..sep], &lower[sep + 1..]);
    if h != hrp {
        return Err(format!("bech32 : préfixe '{h}' au lieu de '{hrp}'"));
    }
    if data.len() < 7 {
        return Err("bech32 : adresse trop courte".into());
    }
    let mut vals = Vec::with_capacity(data.len());
    for c in data.bytes() {
        vals.push(
            CHARSET
                .iter()
                .position(|&x| x == c)
                .ok_or("bech32 : caractère invalide")? as u8,
        );
    }
    let mut exp: Vec<u8> = h.bytes().map(|b| b >> 5).collect();
    exp.push(0);
    exp.extend(h.bytes().map(|b| b & 31));
    exp.extend(&vals);
    let mut chk = 1u32;
    for v in exp {
        let top = chk >> 25;
        chk = ((chk & 0x1ff_ffff) << 5) ^ v as u32;
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= *g;
            }
        }
    }
    if chk != 1 {
        return Err("bech32 : somme de contrôle invalide (bech32m / taproot non géré)".into());
    }
    let payload = &vals[..vals.len() - 6];
    let (&version, prog5) = payload.split_first().ok_or("bech32 : données vides")?;
    if version != 0 {
        return Err(format!("bech32 : version de témoin {version} non gérée"));
    }
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut program = Vec::new();
    for &v in prog5 {
        acc = ((acc << 5) | v as u32) & 0xfff;
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            program.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if bits >= 5 || ((acc << (8 - bits)) & 0xff) != 0 {
        return Err("bech32 : bourrage invalide".into());
    }
    match program.len() {
        20 => {
            let mut s = vec![0x00, 0x14];
            s.extend_from_slice(&program);
            Ok(s)
        }
        32 => {
            let mut s = vec![0x00, 0x20];
            s.extend_from_slice(&program);
            Ok(s)
        }
        n => Err(format!(
            "bech32 : programme de {n} octets non géré (20 ou 32 attendus)"
        )),
    }
}

/// Extrait le `hash160` d'un script P2PKH.
pub fn extract_p2pkh(script: &[u8]) -> Option<[u8; 20]> {
    if script.len() == 25
        && script[0] == 0x76
        && script[1] == 0xa9
        && script[2] == 20
        && script[23] == 0x88
        && script[24] == 0xac
    {
        let mut h = [0u8; 20];
        h.copy_from_slice(&script[3..23]);
        Some(h)
    } else {
        None
    }
}

/// `CScript::IsBCTScript` : `OP_RETURN OP_BEE <bcf_script> <honey_script>`.
pub fn parse_bct_script<'a>(script: &'a [u8], bcf_script: &[u8]) -> Option<&'a [u8]> {
    if script.len() < 4 || script[0] != OP_RETURN || script[1] != OP_BEE {
        return None;
    }
    let mut pos = 2usize;
    let bcf_len = *script.get(pos)? as usize;
    pos += 1;
    if bcf_len >= 0x4c || script.get(pos..pos + bcf_len)? != bcf_script {
        return None;
    }
    pos += bcf_len;
    let honey_len = *script.get(pos)? as usize;
    pos += 1;
    if honey_len >= 0x4c || pos + honey_len != script.len() {
        return None;
    }
    Some(&script[pos..pos + honey_len])
}

pub fn is_bct_tx(tx: &Transaction, bcf_script: &[u8]) -> bool {
    !tx.is_coinbase()
        && !tx.outputs.is_empty()
        && parse_bct_script(&tx.outputs[0].script_pubkey, bcf_script).is_some()
}

/// `GetDeterministicRandString(pindexPrev)` : concatène les `prev_block` en hex? Non :
/// dans LCC `GetDeterministicRandString` concatène `pindexPrev->GetBlockHash().GetHex()` (pour Hive 1.0/1.1/1.2).
fn deterministic_rand_string<H: HeaderHistory>(history: &mut H, prev_h: u32) -> String {
    let mut s = String::new();
    // Dans LCC : concatène les 4 derniers hashes de bloc en hex (ou moins si près du genesis).
    let mut cur = prev_h;
    for _ in 0..4 {
        if let Some(hdr) = history.header_at(cur) {
            s.push_str(&internal_to_hex(&hdr.hash()));
        }
        if cur == 0 {
            break;
        }
        cur -= 1;
    }
    s
}

/// `SER_GETHASH` hash d'une chaîne + éventuellement autres champs pour Hive.
fn serialize_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn bee_hash_sha256d(det_rand: &str, txid_str: &str, bee_nonce: u32) -> U256 {
    let mut buf = Vec::new();
    serialize_str(&mut buf, det_rand);
    serialize_str(&mut buf, txid_str);
    buf.extend_from_slice(&bee_nonce.to_le_bytes());
    let mut h = sha256d(&buf);
    h.reverse();
    U256::from_be_bytes(h)
}

fn bee_hash_minotaur(det_rand: &str, txid_str: &str, bee_nonce: u32) -> U256 {
    let msg = format!("{det_rand}{txid_str}{bee_nonce}");
    let mut h = minotaur_hash(msg.as_bytes(), false);
    h.reverse();
    U256::from_be_bytes(h)
}

fn hash160_pubkey(pk_bytes: &[u8]) -> [u8; 20] {
    let s = Sha256::digest(pk_bytes);
    Ripemd160::digest(s).into()
}

fn verify_compact_sig(det_rand: &str, sig: &[u8; 65], expected_key_id: &[u8; 20]) -> bool {
    let mut buf = Vec::new();
    serialize_str(&mut buf, det_rand);
    let mhash = sha256d(&buf);

    let rec_flag = sig[0];
    if !(27..=34).contains(&rec_flag) {
        return false;
    }
    let rec_id_val = ((rec_flag - 27) & 3) as i32;
    let compressed = ((rec_flag - 27) & 4) != 0;
    let Ok(rec_id) = RecoveryId::from_i32(rec_id_val) else {
        return false;
    };
    let Ok(rsig) = RecoverableSignature::from_compact(&sig[1..65], rec_id) else {
        return false;
    };
    let Ok(msg) = Message::from_slice(&mhash) else {
        return false;
    };
    let secp = Secp256k1::verification_only();
    let Ok(pk) = secp.recover_ecdsa(&msg, &rsig) else {
        return false;
    };
    let pk_bytes = if compressed {
        pk.serialize().to_vec()
    } else {
        pk.serialize_uncompressed().to_vec()
    };
    hash160_pubkey(&pk_bytes) == *expected_key_id
}

/// Vérifie la preuve Hive d'un bloc (`CheckHiveProof`).
pub fn check_hive_proof<H: HeaderHistory, M: CoinMap>(
    block: &Block,
    height: u32,
    history: &mut H,
    coins: &mut M,
) -> Result<(), &'static str> {
    let prev_h = height.checked_sub(1).ok_or("hive-no-prev")?;
    if !bip9_active(history, prev_h, params::DEPLOYMENT_HIVE) {
        return Err("hive-not-enabled");
    }
    let hive_11 = bip9_active(history, prev_h, params::DEPLOYMENT_HIVE_1_1);
    let minotaurx = bip9_active(history, prev_h, params::DEPLOYMENT_MINOTAURX);

    // Vérifie la limite de blocs Hive consécutifs.
    let mut consecutive = 0u32;
    let mut cur = prev_h;
    while let Some(hdr) = history.header_at(cur) {
        if hdr.nonce != params::HIVE_NONCE_MARKER {
            break;
        }
        consecutive += 1;
        if cur == 0 {
            break;
        }
        cur -= 1;
    }
    let max_consec = if hive_11 {
        params::MAX_CONSECUTIVE_HIVE_BLOCKS
    } else {
        1
    };
    if consecutive >= max_consec {
        return Err("hive-too-many-consecutive");
    }

    let (_, bcf_h160) = decode_base58check(params::BEE_CREATION_ADDRESS).unwrap();
    let bcf_script = p2pkh_script(&bcf_h160);
    if block
        .txs
        .iter()
        .skip(1)
        .any(|tx| is_bct_tx(tx, &bcf_script))
    {
        return Err("hive-block-contains-bct");
    }

    let cb = block.txs.first().ok_or("bad-cb-missing")?;
    if cb.outputs.len() < 2 || cb.outputs.len() > 3 {
        return Err("hive-cb-vout-count");
    }
    let spk0 = &cb.outputs[0].script_pubkey;
    if spk0.len() < 144 || spk0[0] != OP_RETURN || spk0[1] != OP_BEE {
        return Err("hive-cb-missing-op-bee");
    }
    let bee_nonce = u32::from_le_bytes(spk0[3..7].try_into().unwrap());
    let bct_claimed_height = u32::from_le_bytes(spk0[8..12].try_into().unwrap());
    let community_contrib = spk0[12] == OP_TRUE;
    let txid_str = std::str::from_utf8(&spk0[14..78]).map_err(|_| "hive-bad-bct-txid")?;
    let txid = hex_to_internal_32(txid_str).ok_or("hive-bad-bct-txid")?;

    let det_rand = deterministic_rand_string(history, prev_h);
    let target = U256::from_compact(next_hive_work_required(history, prev_h, hive_11, minotaurx));
    let bee_hash = if minotaurx {
        bee_hash_minotaur(&det_rand, txid_str, bee_nonce)
    } else {
        bee_hash_sha256d(&det_rand, txid_str, bee_nonce)
    };
    if bee_hash >= target {
        return Err("hive-bee-above-target");
    }

    let sig: [u8; 65] = spk0[79..144].try_into().unwrap();
    let honey_key_id = extract_p2pkh(&cb.outputs[1].script_pubkey).ok_or("hive-bad-honey-addr")?;
    if !verify_compact_sig(&det_rand, &sig, &honey_key_id) {
        return Err("hive-bad-signature");
    }

    let bct_coin: Coin = coins
        .get_coin(&OutPoint { txid, vout: 0 })
        .map_err(|_| "hive-utxo-err")?
        .ok_or("hive-bct-not-found")?;
    if bct_coin.height != bct_claimed_height {
        return Err("hive-bct-height-mismatch");
    }
    let depth = height.saturating_sub(bct_coin.height);
    if depth < params::BEE_GESTATION_BLOCKS {
        return Err("hive-bct-immature");
    }
    if depth > params::BEE_GESTATION_BLOCKS + params::BEE_LIFESPAN_BLOCKS {
        return Err("hive-bct-expired");
    }

    let mut bct_value = bct_coin.value;
    if community_contrib {
        let (_, cf_h160) = decode_base58check(params::HIVE_COMMUNITY_ADDRESS).unwrap();
        let cf_script = p2pkh_script(&cf_h160);
        let cf_coin = coins
            .get_coin(&OutPoint { txid, vout: 1 })
            .map_err(|_| "hive-utxo-err")?
            .ok_or("hive-cf-not-found")?;
        if cf_coin.script != cf_script {
            return Err("hive-cf-bad-script");
        }
        let donation = cf_coin.value;
        let mut expected = (bct_value + donation) / params::COMMUNITY_CONTRIB_FACTOR;
        let bct_mx = bip9_active(history, bct_coin.height, params::DEPLOYMENT_MINOTAURX);
        if bct_mx {
            expected += expected >> 1;
        }
        if donation != expected {
            return Err("hive-cf-bad-amount");
        }
        bct_value += donation;
    }

    let honey_spk = parse_bct_script(&bct_coin.script, &bcf_script).ok_or("hive-not-bct-script")?;
    let bct_honey_key_id = extract_p2pkh(honey_spk).ok_or("hive-bct-bad-honey")?;
    if bct_honey_key_id != honey_key_id {
        return Err("hive-honey-mismatch");
    }

    let cost = bee_cost(bct_coin.height);
    if bct_value < params::MIN_BEE_COST || bct_value < cost {
        return Err("hive-bct-too-cheap");
    }
    let bee_count = (bct_value / cost) as u32;
    if bee_nonce >= bee_count {
        return Err("hive-nonce-out-of-range");
    }

    Ok(())
}

/// Vérifie les règles complètes d'en-tête LCC (bits, PoW scrypt/sha256d/MinotaurX,
/// ou preuve Hive) au-dessus du checkpoint `verify_from`.
pub fn check_block_consensus<H: HeaderHistory, M: CoinMap>(
    block: &Block,
    height: u32,
    verify_from: u32,
    history: &mut H,
    coins: &mut M,
) -> Result<(), &'static str> {
    if height <= verify_from {
        return Ok(());
    }
    let prev_h = height.checked_sub(1).ok_or("bad-genesis")?;
    if crate::pow::bip9_active(history, prev_h, params::DEPLOYMENT_MINOTAURX) {
        block.header.check_version_minotaurx()?;
    }
    let expected = crate::pow::expected_bits(history, prev_h, &block.header);
    if block.header.bits != expected {
        return Err("bad-diffbits");
    }
    if block.header.nonce == params::HIVE_NONCE_MARKER {
        check_hive_proof(block, height, history, coins)?;
    } else if !crate::pow::check_pow(&block.header) {
        return Err("high-hash");
    }
    Ok(())
}

fn hex_to_internal_32(s: &str) -> Option<Hash256> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[31 - i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base58_bee_creation_address_decodes() {
        let (ver, h160) = decode_base58check(params::BEE_CREATION_ADDRESS).unwrap();
        assert_eq!(ver, params::PUBKEY_ADDRESS_PREFIX);
        assert_ne!(h160, [0u8; 20]);
        let (ver2, h160_2) = decode_base58check(params::HIVE_COMMUNITY_ADDRESS).unwrap();
        assert_eq!(ver2, params::PUBKEY_ADDRESS_PREFIX);
        assert_ne!(h160_2, [0u8; 20]);
    }

    #[test]
    fn exact_reward_scales_with_minotaurx_and_hive() {
        let base = params::block_subsidy(2_500_000);
        assert_eq!(exact_block_reward(2_500_000, false, false, 100), base + 100);
        assert_eq!(
            exact_block_reward(2_500_000, false, true, 100),
            (base >> 1) + 100
        );
        assert_eq!(
            exact_block_reward(2_500_000, true, true, 100),
            base + (base >> 1) + 100
        );
    }
}
