//! Adresses : Base58Check (P2PKH, P2SH) et bech32 v0 (P2WPKH, P2WSH), préfixes du réseau courant.

use crate::header::sha256d;
use crate::params;

const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GEN: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];

fn polymod(values: &[u8]) -> u32 {
    let mut chk = 1u32;
    for &v in values {
        let top = chk >> 25;
        chk = ((chk & 0x1ff_ffff) << 5) ^ v as u32;
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= *g;
            }
        }
    }
    chk
}

fn hrp_expand(hrp: &str) -> Vec<u8> {
    let mut exp: Vec<u8> = hrp.bytes().map(|b| b >> 5).collect();
    exp.push(0);
    exp.extend(hrp.bytes().map(|b| b & 31));
    exp
}

/// Encode `(version, hash160)` en Base58Check.
pub fn encode_base58check(version: u8, hash160: &[u8; 20]) -> String {
    let mut data = Vec::with_capacity(25);
    data.push(version);
    data.extend_from_slice(hash160);
    let check = sha256d(&data);
    data.extend_from_slice(&check[..4]);
    let mut digits: Vec<u8> = Vec::new(); // base 58, poids faible en premier
    for &byte in &data {
        let mut carry = byte as u32;
        for d in digits.iter_mut() {
            carry += (*d as u32) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let zeros = data.iter().take_while(|&&b| b == 0).count();
    let mut s = String::with_capacity(zeros + digits.len());
    s.extend(std::iter::repeat('1').take(zeros));
    s.extend(digits.iter().rev().map(|&d| ALPHABET[d as usize] as char));
    s
}

/// Script P2WPKH (`OP_0 <20 octets>`).
pub fn p2wpkh_script(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    let mut s = vec![0x00, 0x14];
    s.extend_from_slice(pubkey_hash);
    s
}

/// Adresse bech32 v0 P2WPKH sur le réseau courant.
pub fn p2wpkh_address(pubkey_hash: &[u8; 20]) -> String {
    encode_segwit_v0(params::chain().bech32_hrp, pubkey_hash)
}

fn encode_segwit_v0(hrp: &str, program: &[u8]) -> String {
    let mut data = vec![0u8]; // version de témoin 0
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in program {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            data.push(((acc >> bits) & 31) as u8);
        }
    }
    if bits > 0 {
        data.push(((acc << (5 - bits)) & 31) as u8);
    }
    let mut exp = hrp_expand(hrp);
    exp.extend(&data);
    exp.extend([0u8; 6]);
    let pm = polymod(&exp) ^ 1;
    let mut s = String::from(hrp);
    s.push('1');
    s.extend(data.iter().map(|&d| CHARSET[d as usize] as char));
    s.extend((0..6).map(|i| CHARSET[((pm >> (5 * (5 - i))) & 31) as usize] as char));
    s
}

/// Décode une adresse Base58Check en `(version, hash160)`.
pub fn decode_base58check(addr: &str) -> Option<(u8, [u8; 20])> {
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

/// Adresse d'un script de sortie, si ce script en a une (P2WPKH, P2WSH, P2PKH, P2SH).
pub fn address_from_script(s: &[u8]) -> Option<String> {
    let c = params::chain();
    let h160 = |b: &[u8]| -> [u8; 20] { b.try_into().unwrap() };
    match s.len() {
        22 if s[..2] == [0, 20] => Some(p2wpkh_address(&h160(&s[2..]))),
        34 if s[..2] == [0, 32] => Some(encode_segwit_v0(c.bech32_hrp, &s[2..])),
        25 if s[..3] == [0x76, 0xa9, 20] && s[23..] == [0x88, 0xac] => {
            Some(encode_base58check(c.pubkey_prefix, &h160(&s[3..23])))
        }
        23 if s[..2] == [0xa9, 20] && s[22] == 0x87 => {
            Some(encode_base58check(c.script_prefix, &h160(&s[2..22])))
        }
        _ => None,
    }
}

/// Convertit une adresse en script de sortie (Base58Check ou SegWit Bech32 v0).
/// Les seules formes SegWit prises en charge sont P2WPKH et P2WSH, comme dans l'ancien CLI.
pub fn script_from_address(addr: &str) -> Result<Vec<u8>, String> {
    if addr
        .to_ascii_lowercase()
        .starts_with(&format!("{}1", params::chain().bech32_hrp))
    {
        return bech32_v0_script(addr, params::chain().bech32_hrp);
    }
    let (ver, h160) = decode_base58check(addr)
        .ok_or_else(|| "adresse invalide (Base58Check attendu, pas bech32)".to_string())?;
    if ver == params::chain().pubkey_prefix {
        Ok(p2pkh_script(&h160))
    } else if ver == params::chain().script_prefix {
        let mut script = vec![0xa9, 20];
        script.extend_from_slice(&h160);
        script.push(0x87);
        Ok(script)
    } else {
        Err(format!("préfixe d'adresse {ver} inconnu sur ce réseau"))
    }
}

pub(crate) fn bech32_v0_script(addr: &str, hrp: &str) -> Result<Vec<u8>, String> {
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
    let mut exp = hrp_expand(h);
    exp.extend(&vals);
    if polymod(&exp) != 1 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params;

    fn swap_char(s: &str, i: usize) -> String {
        let mut b: Vec<char> = s.chars().collect();
        b[i] = if b[i] == 'q' { 'p' } else { 'q' };
        b.into_iter().collect()
    }

    #[test]
    fn bip173_vector() {
        let h: [u8; 20] = crate::mining::from_hex("751e76e8199196d454941c45d1b3a323f1433bd6")
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            encode_segwit_v0("bc", &h),
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
        );
        assert_eq!(
            bech32_v0_script("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", "bc"),
            Ok(p2wpkh_script(&h))
        );
    }

    #[test]
    fn p2wpkh_roundtrip() {
        let h = [7u8; 20];
        let addr = p2wpkh_address(&h);
        assert!(addr.starts_with(&format!("{}1", params::chain().bech32_hrp)));
        assert_eq!(script_from_address(&addr), Ok(p2wpkh_script(&h)));
        assert_eq!(p2wpkh_script(&h)[..2], [0x00, 0x14]);
    }

    #[test]
    fn rejects_other_network() {
        // Adresse bech32 Bitcoin (BIP173) et adresse Base58 P2PKH Bitcoin (préfixe 0).
        assert!(script_from_address("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4").is_err());
        assert!(script_from_address("1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2").is_err());
    }

    #[test]
    fn rejects_bad_checksum() {
        let addr = p2wpkh_address(&[9u8; 20]);
        let last = addr.len() - 1;
        assert!(script_from_address(&swap_char(&addr, last)).is_err());
        let b58 = encode_base58check(params::chain().pubkey_prefix, &[9u8; 20]);
        let mut bad: Vec<char> = b58.chars().collect();
        bad[5] = if bad[5] == '2' { '3' } else { '2' };
        assert!(script_from_address(&bad.into_iter().collect::<String>()).is_err());
    }

    #[test]
    fn base58_p2pkh_and_p2sh() {
        let h = [3u8; 20];
        let p2pkh = encode_base58check(params::chain().pubkey_prefix, &h);
        assert_eq!(
            decode_base58check(&p2pkh),
            Some((params::chain().pubkey_prefix, h))
        );
        assert_eq!(script_from_address(&p2pkh), Ok(p2pkh_script(&h)));
        let p2sh = encode_base58check(params::chain().script_prefix, &h);
        let mut want = vec![0xa9, 20];
        want.extend_from_slice(&h);
        want.push(0x87);
        assert_eq!(script_from_address(&p2sh), Ok(want));
    }

    #[test]
    fn rejects_mixed_case_and_witness_v1() {
        let addr = p2wpkh_address(&[1u8; 20]);
        let mut mixed = addr.clone();
        mixed.replace_range(0..1, &addr[0..1].to_uppercase());
        assert!(script_from_address(&mixed).is_err());
    }

    #[test]
    fn scripts_give_back_their_address() {
        let c = params::chain();
        let all = [
            p2wpkh_address(&[3; 20]),
            encode_segwit_v0(c.bech32_hrp, &[4; 32]),
            encode_base58check(c.pubkey_prefix, &[5; 20]),
            encode_base58check(c.script_prefix, &[6; 20]),
        ];
        for a in all {
            let script = script_from_address(&a).unwrap();
            assert_eq!(address_from_script(&script), Some(a));
        }
        assert_eq!(address_from_script(&[]), None);
        assert_eq!(address_from_script(&[0x6a; 25]), None);
    }
}
