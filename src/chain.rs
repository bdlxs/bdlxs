//! État léger de la chaîne : une ancre (hauteur + hash connus) suivie d'une fenêtre
//! des derniers en-têtes. Sauvegardé dans un petit fichier (~330 Ko) et rechargé au
//! démarrage, ce qui permet de reprendre la synchro sans tout retélécharger.

use crate::header::{hex_to_internal, BlockHeader, Hash256};
use crate::params;
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::Path;

/// Nombre d'en-têtes récents conservés (profondeur de réorg gérée).
pub const WINDOW: usize = 4096;
const MAGIC: &[u8; 8] = b"LCCLITE1";

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub struct Chain {
    /// Hauteur du bloc d'ancre (le premier en-tête stocké est à base_height + 1).
    base_height: u32,
    /// Hash du bloc d'ancre, ordre interne.
    anchor: Hash256,
    headers: VecDeque<BlockHeader>,
    hashes: VecDeque<Hash256>,
}

impl Chain {
    fn new(base_height: u32, anchor: Hash256) -> Self {
        Chain {
            base_height,
            anchor,
            headers: VecDeque::new(),
            hashes: VecDeque::new(),
        }
    }

    /// Départ depuis le dernier checkpoint codé en dur (synchro rapide).
    pub fn from_checkpoint() -> Self {
        let (h, hex) = params::CHECKPOINTS.last().expect("aucun checkpoint");
        Chain::new(*h, hex_to_internal(hex))
    }

    /// Départ depuis le genesis (synchro complète).
    pub fn from_genesis() -> Self {
        Chain::new(0, BlockHeader::genesis().hash())
    }

    pub fn height(&self) -> u32 {
        self.base_height + self.headers.len() as u32
    }

    pub fn tip_hash(&self) -> Hash256 {
        self.hashes.back().copied().unwrap_or(self.anchor)
    }

    /// Hauteur du premier en-tête de la fenêtre (le bloc d'ancre est juste en dessous).
    pub fn window_start(&self) -> u32 {
        self.base_height + 1
    }

    /// En-tête et hash du bloc à la hauteur `h`, s'il est dans la fenêtre.
    pub fn at(&self, h: u32) -> Option<(&BlockHeader, &Hash256)> {
        let i = h.checked_sub(self.window_start())? as usize;
        Some((self.headers.get(i)?, self.hashes.get(i)?))
    }

    pub fn tip_header(&self) -> Option<&BlockHeader> {
        self.headers.back()
    }

    /// Locator pour `getheaders` : les 10 derniers hashes, puis pas doublé, puis l'ancre.
    pub fn locator(&self) -> Vec<Hash256> {
        let n = self.hashes.len();
        let mut loc = Vec::new();
        let mut k = 0usize;
        let mut step = 1usize;
        while k < n {
            loc.push(self.hashes[n - 1 - k]);
            if loc.len() >= 10 {
                step *= 2;
            }
            k += step;
        }
        loc.push(self.anchor);
        loc
    }

    /// Revient au bloc `hash` s'il est dans la fenêtre (ou si c'est l'ancre).
    /// Sert à gérer une réorganisation : renvoie `false` si le point de fork est introuvable.
    pub fn rewind_to(&mut self, hash: &Hash256) -> bool {
        if let Some(i) = self.hashes.iter().position(|x| x == hash) {
            self.headers.truncate(i + 1);
            self.hashes.truncate(i + 1);
            return true;
        }
        if *hash == self.anchor {
            self.headers.clear();
            self.hashes.clear();
            return true;
        }
        false
    }

    /// Ajoute un en-tête déjà validé (`hash` = hash de `h`) et fait glisser la fenêtre.
    pub fn push(&mut self, h: BlockHeader, hash: Hash256) {
        self.headers.push_back(h);
        self.hashes.push_back(hash);
        while self.headers.len() > WINDOW {
            self.headers.pop_front();
            self.anchor = self.hashes.pop_front().unwrap();
            self.base_height += 1;
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut buf = Vec::with_capacity(48 + self.headers.len() * 80);
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&self.base_height.to_le_bytes());
        buf.extend_from_slice(&self.anchor);
        buf.extend_from_slice(&(self.headers.len() as u32).to_le_bytes());
        for h in &self.headers {
            buf.extend_from_slice(&h.serialize());
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, &buf)?;
        fs::rename(&tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<Chain> {
        let data = fs::read(path)?;
        if data.len() < 48 || data[0..8] != MAGIC[..] {
            return Err(bad("fichier de chaîne invalide"));
        }
        let base_height = u32::from_le_bytes(data[8..12].try_into().unwrap());
        let mut anchor = [0u8; 32];
        anchor.copy_from_slice(&data[12..44]);
        let count = u32::from_le_bytes(data[44..48].try_into().unwrap()) as usize;
        if count > WINDOW || data.len() != 48 + count * 80 {
            return Err(bad("taille du fichier de chaîne incohérente"));
        }
        let mut chain = Chain::new(base_height, anchor);
        for i in 0..count {
            let raw: [u8; 80] = data[48 + i * 80..48 + (i + 1) * 80].try_into().unwrap();
            let h = BlockHeader::deserialize(&raw);
            if h.prev_block != chain.tip_hash() {
                return Err(bad("en-têtes non chaînés dans le fichier"));
            }
            let hash = h.hash();
            chain.push(h, hash);
        }
        Ok(chain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(prev: &Hash256, i: u32) -> BlockHeader {
        BlockHeader {
            version: 1,
            prev_block: *prev,
            merkle_root: [i as u8; 32],
            time: i,
            bits: 0x1e0f_fff0,
            nonce: i,
        }
    }

    fn grow(c: &mut Chain, n: u32) {
        for i in 0..n {
            let h = child(&c.tip_hash(), i);
            let hash = h.hash();
            c.push(h, hash);
        }
    }

    #[test]
    fn locator_starts_at_tip_and_ends_at_anchor() {
        let mut c = Chain::from_genesis();
        grow(&mut c, 30);
        let loc = c.locator();
        assert_eq!(loc[0], c.tip_hash());
        assert_eq!(*loc.last().unwrap(), BlockHeader::genesis().hash());
        assert!(loc.len() >= 11);
    }

    #[test]
    fn window_slides() {
        let mut c = Chain::from_genesis();
        grow(&mut c, 4200);
        assert_eq!(c.height(), 4200);
        assert_eq!(c.headers.len(), WINDOW);
        assert_eq!(c.base_height, 104);
    }

    #[test]
    fn rewind_handles_reorg() {
        let mut c = Chain::from_genesis();
        grow(&mut c, 50);
        let target = c.hashes[19];
        assert!(c.rewind_to(&target));
        assert_eq!(c.height(), 20);
        assert_eq!(c.tip_hash(), target);
        assert!(!c.rewind_to(&[9u8; 32]));
    }

    #[test]
    fn save_load_roundtrip() {
        let mut c = Chain::from_genesis();
        grow(&mut c, 100);
        let path = std::env::temp_dir().join("lcc-light-test-chain.dat");
        c.save(&path).unwrap();
        let d = Chain::load(&path).unwrap();
        assert_eq!(d.height(), 100);
        assert_eq!(d.tip_hash(), c.tip_hash());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn checkpoint_start_height() {
        let c = Chain::from_checkpoint();
        assert_eq!(c.height(), 2_500_000);
    }
}
