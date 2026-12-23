//! Mot de passe des commandes RPC sensibles (`choosechain`) : tiré au hasard à chaque démarrage du
//! nœud et gardé dans son dossier de données, lisible par son seul utilisateur. Il écarte les
//! autres utilisateurs de la machine et les pages web, pas un programme lancé par ce même
//! utilisateur, qui peut lire le fichier.

use std::io::Read;
use std::path::Path;

use crate::rpc_client::basic_auth;

const FILE: &str = "rpc.password";
pub const USER: &str = "monnaie";

/// Commandes refusées sans le mot de passe.
pub fn is_protected(method: &str) -> bool {
    method == "choosechain"
}

/// Nouveau mot de passe, écrit dans `dir`.
pub fn create(dir: &Path) -> Result<String, String> {
    let mut secret = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut secret))
        .map_err(|e| format!("/dev/urandom : {e}"))?;
    let password = crate::mining::to_hex(&secret);
    crate::wallet::write_private(&dir.join(FILE), password.as_bytes(), false)?;
    Ok(password)
}

/// Mot de passe du nœud qui tourne avec le dossier `dir`.
pub fn read(dir: &Path) -> Result<String, String> {
    let path = dir.join(FILE);
    std::fs::read_to_string(&path)
        .map(|s| s.trim().to_string())
        .map_err(|e| {
            format!(
                "{} : {e} (nœud arrêté, ou autre --datadir ?)",
                path.display()
            )
        })
}

/// L'en-tête `Authorization` reçu porte le bon mot de passe. Sans mot de passe (`None`), jamais.
pub fn check(password: Option<&str>, header: Option<&str>) -> bool {
    let (Some(password), Some(got)) = (password, header) else {
        return false;
    };
    let want = basic_auth(USER, password);
    // Durée indépendante de l'endroit où les deux diffèrent.
    got.len() == want.len()
        && got
            .bytes()
            .zip(want.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate::testutil::{g, grow, temp_dir};
    use crate::header::internal_to_hex;
    use crate::rpc_client::{RpcClient, RpcConfig};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    #[test]
    fn choosechain_needs_the_password_of_this_start() {
        let dir = temp_dir("rpcauth");
        let mut n = crate::node::open_node(&dir).unwrap();
        let tip = internal_to_hex(grow(&mut n, g(), 2, 1).last().unwrap());
        let node = Arc::new(Mutex::new(n));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let served = Arc::clone(&node);
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let _ = crate::mining::handle_rpc_conn(s, Arc::clone(&served));
            }
        });
        let call = |user: &str, pass: &str, method: &str| {
            RpcClient::new(RpcConfig {
                addr: addr.clone(),
                user: user.into(),
                pass: pass.into(),
            })
            .call(method, json!([tip]))
        };
        assert!(call(USER, "", "choosechain").is_err(), "pas encore créé");

        let old = create(&dir).unwrap();
        let pass = create(&dir).unwrap();
        assert_ne!(old, pass);
        assert_eq!(read(&dir).unwrap(), pass);
        let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        node.lock().unwrap().rpc_password = Some(pass.clone());

        for (user, bad) in [("", ""), (USER, ""), (USER, &old[..]), ("autre", &pass[..])] {
            let e = call(user, bad, "choosechain").unwrap_err();
            assert!(e.contains("mot de passe"), "{e}");
        }
        assert!(call(USER, &pass, "choosechain").is_ok());
        assert!(
            call("", "", "getblockcount").is_ok(),
            "les autres restent libres"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
