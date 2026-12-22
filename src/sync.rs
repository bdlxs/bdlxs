//! Synchronisation des en-têtes (headers-first) avec un pair, au-dessus de `Chain`.
//!
//! Contrôles faits : chaînage, checkpoints, et PoW sha256d / scrypt / MinotaurX.
//! Les blocs Hive (nNonce == 192, preuve dans les transactions) ne sont couverts que par
//! le chaînage et les checkpoints. La difficulté attendue (`bits`) n'est pas recalculée ici
//! (voir `pow::expected_bits`, utilisé à la validation des blocs complets).

use crate::chain::Chain;
use crate::header::{internal_to_hex, BlockHeader, Hash256, PowKind};
use crate::message::{put_varint, Reader};
use crate::params;
use crate::peer::{Peer, PROTOCOL_VERSION};

const MAX_HEADERS: usize = 2000;

/// Ce que `sync_headers` demande à un conteneur d'en-têtes (fenêtre `Chain` ou `HeaderStore` complet).
pub trait HeaderSink {
    fn height(&self) -> u32;
    fn tip_hash(&self) -> Hash256;
    fn locator(&self) -> Vec<Hash256>;
    /// Revient au bloc `hash` s'il est connu ; `false` si le point de fork est introuvable.
    fn rewind_to(&mut self, hash: &Hash256) -> bool;
    fn push(&mut self, h: BlockHeader, hash: Hash256) -> Result<(), String>;
}

impl HeaderSink for Chain {
    fn height(&self) -> u32 {
        Chain::height(self)
    }
    fn tip_hash(&self) -> Hash256 {
        Chain::tip_hash(self)
    }
    fn locator(&self) -> Vec<Hash256> {
        Chain::locator(self)
    }
    fn rewind_to(&mut self, hash: &Hash256) -> bool {
        Chain::rewind_to(self, hash)
    }
    fn push(&mut self, h: BlockHeader, hash: Hash256) -> Result<(), String> {
        Chain::push(self, h, hash);
        Ok(())
    }
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Reprend la synchro depuis l'état de `chain` jusqu'à la pointe du pair.
/// `on_batch` est appelé après chaque lot d'en-têtes (sauvegarde, progression).
pub fn sync_headers<S: HeaderSink>(
    peer: &mut Peer,
    chain: &mut S,
    mut on_batch: impl FnMut(&S),
) -> Result<u32, String> {
    loop {
        // getheaders : version, locator, hash_stop = 0
        let locator = chain.locator();
        let mut p = Vec::new();
        p.extend_from_slice(&(PROTOCOL_VERSION as u32).to_le_bytes());
        put_varint(&mut p, locator.len() as u64);
        for h in &locator {
            p.extend_from_slice(h);
        }
        p.extend_from_slice(&[0u8; 32]);
        peer.send("getheaders", &p).map_err(s)?;

        let payload = loop {
            let (cmd, payload) = peer.recv().map_err(s)?;
            match cmd.as_str() {
                "headers" => break payload,
                "ping" => {
                    peer.send("pong", &payload).map_err(s)?;
                }
                _ => {}
            }
        };

        let mut r = Reader::new(&payload);
        let count = r.varint().map_err(s)? as usize;
        if count > MAX_HEADERS {
            return Err(format!("trop d'en-têtes dans un message : {count}"));
        }

        let mut first = true;
        for _ in 0..count {
            let raw: [u8; 80] = r.take(80).map_err(s)?.try_into().unwrap();
            let tx_count = r.varint().map_err(s)?;
            if tx_count != 0 {
                return Err("nombre de transactions non nul dans un en-tête".into());
            }
            let h = BlockHeader::deserialize(&raw);

            if h.prev_block != chain.tip_hash() {
                // Seul le premier en-tête d'un lot peut démarrer sur un point de fork.
                if !(first && chain.rewind_to(&h.prev_block)) {
                    return Err(format!(
                        "en-tête non chaîné à la hauteur {} (fork hors de la fenêtre ?)",
                        chain.height() + 1
                    ));
                }
            }
            first = false;

            let next = chain.height() + 1;
            match h.pow_kind() {
                PowKind::Sha256d => {
                    if !h.check_pow_sha256d() {
                        return Err(format!("PoW sha256d invalide à la hauteur {next}"));
                    }
                }
                PowKind::Invalid => {
                    return Err(format!(
                        "type de PoW inconnu à la hauteur {next} (version 0x{:08x})",
                        h.version
                    ));
                }
                PowKind::Scrypt | PowKind::MinotaurX => {
                    if !crate::pow::check_pow(&h) {
                        return Err(format!(
                            "PoW {:?} invalide à la hauteur {next}",
                            h.pow_kind()
                        ));
                    }
                }
                // Hive : la preuve est dans les transactions, pas vérifiable avec l'en-tête seul.
                PowKind::Hive => {}
            }

            let hash = h.hash();
            if let Some((_, expected)) = params::CHECKPOINTS.iter().find(|(cp, _)| *cp == next) {
                if internal_to_hex(&hash) != *expected {
                    return Err(format!("checkpoint {next} non respecté"));
                }
            }
            chain.push(h, hash)?;
        }

        on_batch(chain);
        if count < MAX_HEADERS {
            return Ok(chain.height());
        }
    }
}
