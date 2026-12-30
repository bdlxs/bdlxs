//! Les 24 mots du portefeuille (BIP39, liste anglaise) et les clés qui en sont tirées (BIP32, chemin
//! BIP84 `m/84'/MONNAIE'/0'/chaine/n`). La chaîne 0 sert aux adresses et à la monnaie rendue ;
//! la chaîne 1 sert à retrouver la monnaie rendue par d'autres portefeuilles.

use bip39::{Language, Mnemonic};
use hmac::{Hmac, Mac};
use secp256k1::{PublicKey, Scalar, Secp256k1, SecretKey, SignOnly};
use sha2::Sha512;
use zeroize::Zeroizing;

pub const COUNT: usize = 24;
/// Numéro de monnaie de BXL (« BXL » en ASCII ; non inscrit à SLIP-0044). Ne doit plus changer.
const COIN_TYPE: u32 = 0x0042_584c;
/// Celui de tous les réseaux de test.
const TEST_COIN_TYPE: u32 = 1;
const HARDENED: u32 = 1 << 31;

/// Ce que les mots représentent.
pub type Entropy = Zeroizing<[u8; 32]>;

pub fn phrase(entropy: &Entropy) -> Zeroizing<String> {
    let m = Mnemonic::from_entropy_in(Language::English, &entropy[..]).expect("32 octets");
    Zeroizing::new(m.words().collect::<Vec<_>>().join(" "))
}

/// Un seul mot, de la liste.
pub fn known(word: &str) -> bool {
    let word = Zeroizing::new(word.trim().to_lowercase());
    Language::English.find_word(&word).is_some()
}

/// Relit les mots tapés. L'erreur donne leur place, jamais les mots.
pub fn read(text: &str) -> Result<Entropy, String> {
    let words: Vec<Zeroizing<String>> = text
        .split_whitespace()
        .map(|w| Zeroizing::new(w.to_lowercase()))
        .collect();
    if words.len() != COUNT {
        return Err(format!("{COUNT} mots attendus, {} reçus", words.len()));
    }
    if let Some(i) = words
        .iter()
        .position(|w| Language::English.find_word(w).is_none())
    {
        return Err(format!("le mot n° {} n'est pas dans la liste", i + 1));
    }
    let joined = words
        .iter()
        .fold(Zeroizing::new(String::new()), |mut s, w| {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(w);
            s
        });
    let m = Mnemonic::parse_in_normalized(Language::English, &joined)
        .map_err(|_| "ces mots ne vont pas ensemble : l'un est faux, ou l'ordre est mauvais")?;
    let bytes = Zeroizing::new(m.to_entropy());
    let mut entropy = Zeroizing::new([0; 32]);
    entropy.copy_from_slice(&bytes);
    Ok(entropy)
}

/// Clé et code de chaîne (BIP32).
struct Node {
    key: SecretKey,
    chain: Zeroizing<[u8; 32]>,
}

impl Node {
    fn new(hmac_key: &[u8], data: &[&[u8]], parent: Option<&SecretKey>) -> Result<Node, String> {
        let mut mac = Hmac::<Sha512>::new_from_slice(hmac_key).expect("toute longueur");
        data.iter().for_each(|d| mac.update(d));
        let out: Zeroizing<[u8; 64]> = Zeroizing::new(mac.finalize().into_bytes().into());
        // Une chance sur 2^127 : BIP32 demande alors de passer à la suivante.
        let bad = |_| "clé impossible à calculer".to_string();
        let left = SecretKey::from_slice(&out[..32]).map_err(bad)?;
        let key = match parent {
            Some(p) => p.add_tweak(&Scalar::from(left)).map_err(bad)?,
            None => left,
        };
        let mut chain = Zeroizing::new([0; 32]);
        chain.copy_from_slice(&out[32..]);
        Ok(Node { key, chain })
    }

    fn child(&self, secp: &Secp256k1<SignOnly>, n: u32) -> Result<Node, String> {
        let head = Zeroizing::new(if n >= HARDENED {
            let mut b = vec![0];
            b.extend_from_slice(&self.key.secret_bytes());
            b
        } else {
            PublicKey::from_secret_key(secp, &self.key)
                .serialize()
                .to_vec()
        });
        self.derive(&head, n)
    }

    fn derive(&self, head: &[u8], n: u32) -> Result<Node, String> {
        Node::new(&self.chain[..], &[head, &n.to_be_bytes()], Some(&self.key))
    }

    fn path(seed: &[u8], path: &[u32]) -> Result<Node, String> {
        let secp = Secp256k1::signing_only();
        let root = Node::new(b"Bitcoin seed", &[seed], None)?;
        path.iter().try_fold(root, |n, i| n.child(&secp, *i))
    }
}

/// Clés `range` de la chaîne 0 ou 1, sur ce réseau (`main`, `test`, `regtest`).
pub fn keys(
    entropy: &Entropy,
    network: &str,
    chain: u32,
    range: std::ops::Range<usize>,
) -> Result<Vec<SecretKey>, String> {
    let m = Mnemonic::from_entropy_in(Language::English, &entropy[..]).expect("32 octets");
    let seed = Zeroizing::new(m.to_seed_normalized(""));
    let coin = match network {
        "main" => COIN_TYPE,
        _ => TEST_COIN_TYPE,
    };
    let account = [84 | HARDENED, coin | HARDENED, HARDENED, chain];
    let node = Node::path(&seed[..], &account)?;
    // La clé publique de la chaîne, la même pour toutes : calculée une fois.
    let head = PublicKey::from_secret_key(&Secp256k1::signing_only(), &node.key).serialize();
    range
        .map(|i| {
            let i = u32::try_from(i).ok().filter(|i| *i < HARDENED);
            Ok(node.derive(&head, i.ok_or("trop de clés")?)?.key)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mining::{from_hex, to_hex};

    /// Vecteurs publiés de BIP39 (24 mots).
    #[test]
    fn bip39_vectors() {
        for (entropy, words) in [
            ("00".repeat(32), format!("{}art", "abandon ".repeat(23))),
            ("ff".repeat(32), format!("{}vote", "zoo ".repeat(23))),
            (
                "68a79eaca2324873eacc50cb9c6eca8cc68ea5d936f98787c60c7ebc74e6ce7c".into(),
                "hamster diagram private dutch cause delay private meat slide toddler razor book \
                 happy fancy gospel tennis maple dilemma loan word shrug inflict delay length"
                    .into(),
            ),
        ] {
            let e: Entropy = Zeroizing::new(from_hex(&entropy).unwrap().try_into().unwrap());
            assert_eq!(*phrase(&e), words);
            assert_eq!(read(&words).unwrap(), e);
            assert_eq!(read(&format!("  {}\n", words.to_uppercase())).unwrap(), e);
        }
    }

    #[test]
    fn bad_words_say_where_but_not_what() {
        let good = format!("{}art", "abandon ".repeat(23));
        assert!(read("abandon art")
            .unwrap_err()
            .contains("24 mots attendus, 2"));
        let e = read(&good.replacen("abandon abandon", "abandon secrett", 1)).unwrap_err();
        assert!(e.contains("n° 2") && !e.contains("secrett"), "{e}");
        assert!(read(&good.replace("art", "zoo"))
            .unwrap_err()
            .contains("ensemble"));
    }

    /// Vecteurs 1 et 3 de BIP32 (le 3 : zéros en tête à garder).
    #[test]
    fn bip32_vectors() {
        let h = HARDENED;
        for (seed, path, key) in [
            (
                "000102030405060708090a0b0c0d0e0f",
                vec![],
                "e8f32e723decf4051aefac8e2c93c9c5b214313817cdb01a1494b917c8436b35",
            ),
            (
                "000102030405060708090a0b0c0d0e0f",
                vec![h, 1, 2 | h, 2, 1_000_000_000],
                "471b76e389e528d6de6d816857e012c5455051cad6660850e58372a6c3e6e7c8",
            ),
            (
                "4b381541583be4423346c643850da4b320e46a87ae3d2a4e6da11eba819cd4acba45d239319ac14f863b8d5ab5a0d0c64d2e8a1e7d1457df2e5a3c51c73235be",
                vec![h],
                "491f7a2eebc7b57028e0d3faa0acda02e75c33b03c48fb288c41e2ea44e1daef",
            ),
        ] {
            let n = Node::path(&from_hex(seed).unwrap(), &path).unwrap();
            assert_eq!(to_hex(&n.key.secret_bytes()), key);
        }
    }

    /// Adresse du premier compte de l'exemple de BIP84, avec le numéro de monnaie de Bitcoin.
    #[test]
    fn bip84_vector() {
        let words = format!("{}about", "abandon ".repeat(11));
        let m = Mnemonic::parse_in_normalized(Language::English, &words).unwrap();
        let path = [84 | HARDENED, HARDENED, HARDENED, 0, 0];
        let n = Node::path(&m.to_seed_normalized(""), &path).unwrap();
        let public = PublicKey::from_secret_key(&Secp256k1::signing_only(), &n.key);
        assert_eq!(
            to_hex(&public.serialize()),
            "0330d54fd0dd420a6e5f8d3624f5f3482cae350f79d5f0753bf5beef9c2d91af3c"
        );
    }

    #[test]
    fn key_ranges_agree_and_networks_differ() {
        let e: Entropy = Zeroizing::new([7; 32]);
        let all = keys(&e, "main", 0, 0..5).unwrap();
        assert_eq!(all[2..], keys(&e, "main", 0, 2..5).unwrap());
        assert_ne!(all, keys(&e, "regtest", 0, 0..5).unwrap());
    }
}
