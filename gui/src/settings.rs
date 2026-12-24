//! Choix gardés d'une ouverture à l'autre : langue, et pool à démarrer.

use std::path::Path;

use monnaie::wallet::write_private;
use serde_json::{json, Value};

const FILE: &str = "wallet-gui-settings.json";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    /// `None` : pas encore choisi, donc anglais.
    pub english: Option<bool>,
    pub pool: bool,
}

impl Settings {
    /// Fichier absent ou abîmé : réglages de départ, rien d'important n'y est.
    pub fn load(datadir: &Path) -> Settings {
        let raw = std::fs::read(datadir.join(FILE)).unwrap_or_default();
        let v: Value = serde_json::from_slice(&raw).unwrap_or_default();
        Settings {
            english: v["english"].as_bool(),
            pool: v["pool"] == true,
        }
    }

    pub fn save(&self, datadir: &Path) {
        let v = json!({ "english": self.english, "pool": self.pool });
        if let Err(e) = write_private(&datadir.join(FILE), v.to_string().as_bytes(), false) {
            eprintln!("réglages : {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_kept() {
        let dir = crate::engine::tests::temp_dir("reglages");
        assert_eq!(Settings::load(&dir), Settings::default());
        let s = Settings {
            english: Some(true),
            pool: true,
        };
        s.save(&dir);
        assert_eq!(Settings::load(&dir), s);
        std::fs::write(dir.join(FILE), "{").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
