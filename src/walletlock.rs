//! Mot de passe du portefeuille : les clés privées sont chiffrées par XChaCha20-Poly1305 avec une clé
//! tirée du mot de passe par Argon2id. Le reste du fichier (clés publiques) reste lisible, pour
//! afficher le solde et donner des adresses sans mot de passe.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::mining::{from_hex, to_hex};

/// Effacé de la mémoire après usage.
pub type Password = Zeroizing<String>;

pub const MIN_PASSWORD: usize = 8;
/// Mémoire (Kio) et passes d'Argon2id : environ une demi-seconde par essai de mot de passe.
/// Dans un navigateur, un téléphone n'aurait pas la mémoire. Chaque fichier garde ses propres chiffres.
const MEMORY: u32 = if cfg!(test) {
    1 << 10
} else if cfg!(target_arch = "wasm32") {
    64 << 10
} else {
    256 << 10
};
const PASSES: u32 = 3;
/// Un fichier modifié ne peut pas demander plus.
const MAX_MEMORY: u32 = 2 << 20;
const MAX_PASSES: u32 = 100;

/// Seule erreur possible avec un fichier entier : le chiffrement ne distingue pas les deux cas.
pub const WRONG_PASSWORD: &str = "mot de passe incorrect (ou fichier du portefeuille modifié)";

#[derive(Clone)]
pub struct Lock {
    memory: u32,
    passes: u32,
    salt: [u8; 16],
    nonce: [u8; 24],
    data: Vec<u8>,
    /// Présente une fois le mot de passe donné.
    key: Option<Zeroizing<[u8; 32]>>,
}

/// Hasard du système, jamais un générateur du programme.
#[cfg(unix)]
fn fill_random(b: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(b))
        .map_err(|e| format!("/dev/urandom : {e}"))
}

#[cfg(windows)]
fn fill_random(b: &mut [u8]) -> Result<(), String> {
    getrandom::fill(b).map_err(|e| format!("hasard du système : {e}"))
}

/// Celui du navigateur (`crypto.getRandomValues`), donné par la page.
#[cfg(target_arch = "wasm32")]
fn fill_random(b: &mut [u8]) -> Result<(), String> {
    #[link(wasm_import_module = "env")]
    extern "C" {
        fn random(to: *mut u8, len: usize);
    }
    // La page écrit exactement `len` octets, ou lève une erreur qui arrête tout.
    unsafe { random(b.as_mut_ptr(), b.len()) };
    Ok(())
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    fill_random(&mut b)?;
    Ok(b)
}

pub fn check_new_password(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(format!(
            "mot de passe trop court : au moins {MIN_PASSWORD} caractères"
        ));
    }
    Ok(())
}

impl Lock {
    /// Nouveau mot de passe, avec un sel neuf ; rien n'est encore chiffré.
    pub fn new(password: &str) -> Result<Lock, String> {
        check_new_password(password)?;
        let mut lock = Lock {
            memory: MEMORY,
            passes: PASSES,
            salt: random()?,
            nonce: [0; 24],
            data: Vec::new(),
            key: None,
        };
        lock.key = Some(lock.derive(password)?);
        Ok(lock)
    }

    fn derive(&self, password: &str) -> Result<Zeroizing<[u8; 32]>, String> {
        let err = |e: argon2::Error| format!("mot de passe : {e}");
        let params = argon2::Params::new(self.memory, self.passes, 1, Some(32)).map_err(err)?;
        let kdf = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut key = Zeroizing::new([0u8; 32]);
        kdf.hash_password_into(password.as_bytes(), &self.salt, &mut key[..])
            .map_err(err)?;
        Ok(key)
    }

    pub fn salt(&self) -> &[u8; 16] {
        &self.salt
    }

    pub fn is_open(&self) -> bool {
        self.key.is_some()
    }

    /// Chiffre `secrets`, lié à `public` (relu tel quel à l'ouverture), avec un nonce neuf.
    pub fn seal(&mut self, secrets: &[u8], public: &[u8]) -> Result<(), String> {
        let key = self.key.as_ref().ok_or("portefeuille verrouillé")?;
        self.nonce = random()?;
        let msg = Payload {
            msg: secrets,
            aad: public,
        };
        self.data = XChaCha20Poly1305::new(&Key::from(**key))
            .encrypt(&XNonce::from(self.nonce), msg)
            .map_err(|_| "chiffrement impossible")?;
        Ok(())
    }

    /// Rend les clés privées si `password` est le bon, et reste ouvert.
    pub fn open(&mut self, password: &str, public: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let key = self.derive(password)?;
        let msg = Payload {
            msg: &self.data,
            aad: public,
        };
        let secrets = XChaCha20Poly1305::new(&Key::from(*key))
            .decrypt(&XNonce::from(self.nonce), msg)
            .map_err(|_| WRONG_PASSWORD)?;
        self.key = Some(key);
        Ok(Zeroizing::new(secrets))
    }

    pub fn to_json(&self) -> Value {
        json!({
            "kdf": "argon2id", "memory_kib": self.memory, "passes": self.passes,
            "salt": to_hex(&self.salt), "cipher": "xchacha20poly1305",
            "nonce": to_hex(&self.nonce), "data": to_hex(&self.data),
        })
    }

    pub fn from_json(v: &Value) -> Option<Lock> {
        let bytes = |name: &str| from_hex(v[name].as_str()?);
        let number = |name: &str, max: u32| {
            let n = u32::try_from(v[name].as_u64()?).ok()?;
            (1..=max).contains(&n).then_some(n)
        };
        if v["kdf"] != "argon2id" || v["cipher"] != "xchacha20poly1305" {
            return None;
        }
        Some(Lock {
            memory: number("memory_kib", MAX_MEMORY)?,
            passes: number("passes", MAX_PASSES)?,
            salt: bytes("salt")?.try_into().ok()?,
            nonce: bytes("nonce")?.try_into().ok()?,
            data: bytes("data")?,
            key: None,
        })
    }
}
