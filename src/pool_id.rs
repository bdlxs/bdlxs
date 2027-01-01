//! Marque publique facultative, commune aux deux algorithmes. Elle n'authentifie personne.
use crate::block::encode_bip34_height;

pub const UNATTRIBUTED: &[u8] = b"/BXL:private/";

/// Ne jamais exposer implicitement le nom de la machine ou l'adresse du portefeuille.
pub fn configured_tag() -> Result<Vec<u8>, String> {
    match std::env::var("BDL_POOL_ID") {
        Ok(id) => tag(&id),
        Err(std::env::VarError::NotPresent) => Ok(UNATTRIBUTED.to_vec()),
        Err(_) => Err("BDL_POOL_ID : texte non valide".into()),
    }
}

fn tag(id: &str) -> Result<Vec<u8>, String> {
    if !(3..=24).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || id.starts_with('-')
        || id.ends_with('-')
        || id == "private"
    {
        return Err("BDL_POOL_ID : 3 à 24 lettres minuscules ASCII ou chiffres, tirets intérieurs, sauf private".into());
    }
    Ok(format!("/BXL:{id}/").into_bytes())
}

/// Lire uniquement la première poussée après la hauteur, jamais un fragment du nonce.
pub(crate) fn declared(height: u32, script: &[u8]) -> Option<&str> {
    let tail = script.strip_prefix(encode_bip34_height(height).as_slice())?;
    let (&n, data) = tail.split_first()?;
    if !(1..=75).contains(&n) {
        return None;
    }
    let raw = data.get(..usize::from(n))?;
    let text = std::str::from_utf8(raw).ok()?;
    if text == "/rodb2008.com/" {
        return Some("rodb2008.com");
    }
    let id = text.strip_prefix("/BXL:")?.strip_suffix('/')?;
    tag(id).ok()?;
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_declared_id_is_attributed() {
        for height in [1, 16, 17, 128, 13001] {
            for (raw, expected) in [
                (b"/BXL:nord-2/".as_slice(), Some("nord-2")),
                (UNATTRIBUTED, None),
                (b"/BDLXS/", None),
                (b"BDLXS-CPU", None),
                (b"/rodb2008.com/", Some("rodb2008.com")),
                (b"/BXL:bad/id/", None),
            ] {
                let mut script = encode_bip34_height(height);
                script.push(raw.len() as u8);
                assert_eq!(declared(height, &script), None);
                script.extend(raw);
                script.extend(b"/BXL:fake/");
                assert_eq!(declared(height, &script), expected);
            }
        }
    }
    #[test]
    fn limit_public_ids() {
        for id in [
            "",
            "ab",
            "bad/id",
            "bad\nname",
            "àbc",
            "ABC",
            "-abc",
            "abc-",
            "private",
            &"x".repeat(25),
        ] {
            assert!(tag(id).is_err());
        }
        assert_eq!(tag("nord-2").unwrap(), b"/BXL:nord-2/");
    }
}
