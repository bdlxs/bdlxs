//! Portefeuille en ligne : le code de `monnaie`, dans le navigateur. Les clés et le mot de passe n'en
//! sortent jamais. La page (`site/wallet.js`) garde le fichier du portefeuille, le même que celui de
//! la fenêtre, et pose au nœud les questions que ce module lui demande.
//!
//! Une seule entrée, en JSON. Une question sans réponse rend `{"need": …}` : la page va la chercher
//! et recommence, avec la réponse en plus. Rien n'est gardé entre deux appels.

use std::cell::RefCell;

use monnaie::lang::{set_english, tr};
use monnaie::tx::Transaction;
use monnaie::wallet::{self, format_amount, parse_amount, NodeRpc, Wallet};
use monnaie::{mining, words};
use serde_json::{json, Value};
use zeroize::Zeroizing;

/// Adresses sans pièce cherchées après la dernière trouvée, puis gardées d'avance. Bien moins que la
/// fenêtre, qui interroge son propre nœud.
const GAP: usize = 1_000;
const AHEAD: usize = 100;

/// Les réponses déjà obtenues du nœud ; la première question sans réponse est retenue.
struct Answers<'a> {
    known: &'a [Value],
    need: RefCell<Option<Value>>,
}

impl NodeRpc for Answers<'_> {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let same = |a: &&Value| a["method"] == method && a["params"] == params;
        match self.known.iter().find(same) {
            Some(a) => match a["error"].as_str() {
                Some(e) => Err(e.to_string()),
                None => Ok(a["result"].clone()),
            },
            None => {
                let ask = json!({ "method": method, "params": params });
                self.need.borrow_mut().get_or_insert(ask);
                Err("réponse attendue".into())
            }
        }
    }
}

/// Une demande de la page, et sa réponse.
pub fn answer(request: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(request) else {
        return json!({ "error": "json" }).to_string();
    };
    set_english(v["lang"] != "fr");
    let rpc = Answers {
        known: v["answers"].as_array().map_or(&[], Vec::as_slice),
        need: RefCell::new(None),
    };
    let result = run(&v, &rpc);
    if let Some(need) = rpc.need.into_inner() {
        return json!({ "need": need }).to_string();
    }
    match result {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "error": tr(e) }).to_string(),
    }
}

fn run(v: &Value, rpc: &dyn NodeRpc) -> Result<Value, String> {
    let text = |name: &str| v[name].as_str().unwrap_or("");
    let network = text("network");
    let params = [
        monnaie::params::Network::Main,
        monnaie::params::Network::Testnet,
        monnaie::params::Network::Regtest,
    ];
    let chosen = params.into_iter().find(|n| n.name() == network);
    if !monnaie::params::select(chosen.ok_or("le nœud suit un autre réseau")?) {
        return Err("le nœud suit un autre réseau".into());
    }
    let load = || Wallet::from_text(text("file"), network);
    let unlocked = || {
        let mut w = load()?;
        w.unlock(text("password"))?;
        Ok::<_, String>(w)
    };
    match text("op") {
        "words" => Ok(json!({ "words": *words::phrase(&Wallet::new_words()?) })),
        // Les mots tapés sont-ils bons ? Dit la place d'une erreur, jamais le mot.
        "check" => words::read(text("words")).map(|_| json!({})),
        "create" => {
            let entropy = words::read(text("words"))?;
            let mut w = Wallet::from_new_words(network, entropy, text("password"))?;
            saved(&mut w)
        }
        "restore" => {
            let (entropy, password) = (words::read(text("words"))?, text("password"));
            let mut w = Wallet::rebuild(network, entropy, password, rpc, GAP, AHEAD)?;
            if w.given().is_empty() {
                w.next_address()?;
            }
            saved(&mut w)
        }
        "view" => {
            let w = load()?;
            let last = w.given().last().ok_or("Portefeuille illisible")?;
            let b = w.balance(rpc)?;
            Ok(
                json!({ "address": w.address(last), "available": format_amount(b.available),
                "maturing": format_amount(b.maturing), "growing": b.maturing > 0,
                "recent": (b.recent > 0).then(|| format_amount(b.recent)) }),
            )
        }
        "address" => {
            let mut w = load()?;
            w.next_address()?;
            saved(&mut w)
        }
        "show" => {
            let w = unlocked()?;
            let words: Zeroizing<String> = w.words().ok_or("pas de 24 mots")?;
            Ok(json!({ "words": *words }))
        }
        "prepare" => {
            let d = load()?.prepare(
                rpc,
                text("to"),
                parse_amount(text("amount"))?,
                None,
                &|_| false,
            )?;
            Ok(
                json!({ "amount": format_amount(d.amount), "fee": format_amount(d.fee),
                "total": format_amount(d.amount + d.fee) }),
            )
        }
        // Signe seulement : la page enregistre le fichier, puis donne la transaction au nœud.
        "sign" => {
            // Sans le mot de passe d'abord : les questions au nœud ne le font pas recalculer.
            let amount = parse_amount(text("amount"))?;
            let mut d = load()?.prepare(rpc, text("to"), amount, None, &|_| false)?;
            if format_amount(d.fee) != text("fee") {
                return Err("les frais viennent de changer : vérifiez, puis recommencez".into());
            }
            let w = unlocked()?;
            let next = w.signed(&mut d)?;
            let file = next.map(|mut w| w.to_text()).transpose()?;
            Ok(json!({ "file": file.as_ref().map(|f| f.as_str()),
                "hex": mining::to_hex(&d.tx.serialize(true)) }))
        }
        "broadcast" => {
            let raw = mining::from_hex(text("hex")).ok_or("hex invalide")?;
            let tx = Transaction::from_bytes(&raw).map_err(|e| e.to_string())?;
            let txid = wallet::broadcast(rpc, &tx).map_err(|e| wallet::explain(&tx, &e))?;
            Ok(json!({ "txid": txid }))
        }
        "qr" => {
            let code = qrcode::QrCode::new(text("text")).map_err(|e| e.to_string())?;
            let wide = code.width();
            let dark = code.to_colors();
            let dark = dark.iter().enumerate();
            let dark = dark.filter(|(_, c)| **c == qrcode::Color::Dark);
            let path: String = dark
                .map(|(i, _)| format!("M{} {}h1v1h-1z", i % wide, i / wide))
                .collect();
            Ok(json!({ "width": wide, "path": path }))
        }
        _ => Err("op".into()),
    }
}

fn saved(w: &mut Wallet) -> Result<Value, String> {
    Ok(json!({ "file": *w.to_text()? }))
}

/// Place pour une demande de `len` octets, que la page remplit.
#[no_mangle]
pub extern "C" fn room(len: usize) -> *mut u8 {
    Box::leak(vec![0u8; len].into_boxed_slice()).as_mut_ptr()
}

/// Traite la demande écrite dans `room(len)`. Rend l'adresse de la réponse : sa longueur sur quatre
/// octets, puis son texte. La page jette ensuite toute la mémoire de ce module.
///
/// # Safety
/// `ptr` vient de `room(len)` et ne sert qu'une fois.
#[no_mangle]
pub unsafe extern "C" fn ask(ptr: *mut u8, len: usize) -> *const u8 {
    let request = Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len));
    let out = answer(&String::from_utf8_lossy(&request));
    let mut bytes = (out.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(out.as_bytes());
    Box::leak(bytes.into_boxed_slice()).as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "mot-de-passe-d-essai";

    /// Fait une demande en répondant aux questions avec `node`.
    fn ask(mut v: Value, node: &dyn Fn(&str, &Value) -> Result<Value, String>) -> Value {
        v["network"] = json!("regtest");
        v["lang"] = json!("fr");
        v["answers"] = json!([]);
        for _ in 0..100 {
            let r: Value = serde_json::from_str(&answer(&v.to_string())).unwrap();
            let Some(need) = r.get("need") else { return r };
            // Rien de secret ne part vers le nœud.
            for secret in ["password", "words"] {
                if let Some(s) = v[secret].as_str() {
                    assert!(!need.to_string().contains(s));
                }
            }
            let mut a = need.clone();
            match node(need["method"].as_str().unwrap(), &need["params"]) {
                Ok(r) => a["result"] = r,
                Err(e) => a["error"] = json!(e),
            }
            v["answers"].as_array_mut().unwrap().push(a);
        }
        panic!("sans fin")
    }

    /// Un nœud où le script `rich` a une pièce de 5 BXL.
    fn node(rich: String) -> impl Fn(&str, &Value) -> Result<Value, String> {
        move |method, params| match method {
            "getblockchaininfo" => Ok(json!({ "chain": "regtest", "blocks": 9 })),
            "getmempoolinfo" => Ok(json!({ "minrate": 1000 })),
            "listunspent" => {
                let asked = params[0].as_array().unwrap();
                assert!(asked.len() <= mining::MAX_LISTUNSPENT_SCRIPTS);
                let coin = json!({ "txid": "11".repeat(32), "vout": 0, "value": 500_000_000,
                    "height": 1, "coinbase": false, "confirmations": 9, "spendable": true,
                    "script": rich });
                Ok(match asked.contains(&json!(rich)) {
                    true => json!([coin]),
                    false => json!([]),
                })
            }
            _ => Err(format!("RPC {method} error: transaction refusée : essai")),
        }
    }

    fn script(address: &str) -> String {
        mining::to_hex(&monnaie::address::script_from_address(address).unwrap())
    }

    #[test]
    fn a_wallet_lives_from_words_to_payment() {
        let none = node(String::new());
        let words = ask(json!({ "op": "words" }), &none)["words"].clone();
        let made = ask(
            json!({ "op": "create", "words": words, "password": PASSWORD }),
            &none,
        );
        let file = made["file"].as_str().unwrap().to_string();
        assert!(!file.contains(words.as_str().unwrap().split(' ').next_back().unwrap()));
        let v = ask(json!({ "op": "view", "file": file }), &none);
        assert_eq!(v["available"], "0.00000000");
        let address = v["address"].as_str().unwrap().to_string();

        // Le même fichier dans la fenêtre, avec les mêmes mots.
        let mut w = Wallet::from_text(&file, "regtest").unwrap();
        w.unlock(PASSWORD).unwrap();
        assert_eq!(*w.words().unwrap(), words.as_str().unwrap());
        assert_eq!(w.address(0), address);

        let shown = |p: &str| ask(json!({ "op": "show", "file": file, "password": p }), &none);
        assert_eq!(shown(PASSWORD)["words"], words);
        assert!(shown("un-autre-mot")["error"]
            .as_str()
            .unwrap()
            .contains("incorrect"));

        // Envoi : préparé, signé, enregistré.
        let rich = node(script(&address));
        let pay = json!({ "op": "prepare", "file": file, "to": address, "amount": "1.5" });
        let p = ask(pay.clone(), &rich);
        assert_eq!(p["amount"], "1.50000000", "{p}");
        let mut sign = pay;
        (sign["op"], sign["password"]) = (json!("sign"), json!(PASSWORD));
        sign["fee"] = json!("0.00000001");
        assert!(ask(sign.clone(), &rich)["error"]
            .as_str()
            .unwrap()
            .contains("frais"));
        sign["fee"] = p["fee"].clone();
        let signed = ask(sign, &rich);
        let after = Wallet::from_text(signed["file"].as_str().unwrap(), "regtest").unwrap();
        assert_eq!(after.key_counts().0, 2, "adresse de la monnaie rendue");
        let hex = signed["hex"].as_str().unwrap();
        let tx = Transaction::from_bytes(&mining::from_hex(hex).unwrap()).unwrap();
        assert_eq!(tx.outputs.iter().map(|o| o.value).max(), Some(349_999_859));

        let refused = ask(json!({ "op": "broadcast", "hex": hex }), &rich);
        let refused = refused["error"].as_str().unwrap();
        assert!(refused.starts_with("rien n'a été envoyé"), "{refused}");
        let lost = ask(json!({ "op": "broadcast", "hex": hex }), &|_, _| {
            Err("sans réponse".into())
        });
        assert!(lost["error"].as_str().unwrap().contains("peut-être parti"));
    }

    #[test]
    fn words_bring_the_wallet_back() {
        let words = format!("{}art", "abandon ".repeat(23));
        let network = "regtest";
        let mut w =
            Wallet::from_new_words(network, words::read(&words).unwrap(), PASSWORD).unwrap();
        let far = (0..250).map(|_| w.next_address().unwrap()).last().unwrap();
        let restore = |to: &str, words: &str| {
            let v = json!({ "op": "restore", "words": words, "password": PASSWORD });
            ask(v, &node(script(to)))
        };
        let back = restore(&far, &words);
        let v = ask(
            json!({ "op": "view", "file": back["file"] }),
            &node(script(&far)),
        );
        assert_eq!(v["available"], "5.00000000");
        assert_eq!(v["address"], far);
        assert!(restore(&far, "abandon art")["error"].is_string());
        // Rien trouvé : un portefeuille quand même, avec une adresse.
        let elsewhere = ask(
            json!({ "op": "restore", "words": words, "password": PASSWORD }),
            &node(String::new()),
        );
        let v = ask(
            json!({ "op": "view", "file": elsewhere["file"] }),
            &node(String::new()),
        );
        assert_eq!(
            v["address"],
            Wallet::from_text(elsewhere["file"].as_str().unwrap(), network)
                .unwrap()
                .address(0)
        );
    }

    #[test]
    fn restore_with_change_only_gives_a_chain_zero_address() {
        let phrase = format!("{}art", "abandon ".repeat(23));
        let entropy = words::read(&phrase).unwrap();
        let [normal, change] = [0, 1].map(|chain| {
            let key = words::keys(&entropy, "regtest", chain, 0..1).unwrap()[0];
            Wallet::from_secrets("regtest", vec![key.secret_bytes()]).unwrap()
        });
        let rpc = node(mining::to_hex(&change.script(0)));
        let back = ask(
            json!({ "op": "restore", "words": phrase, "password": PASSWORD }),
            &rpc,
        );
        let v = ask(json!({ "op": "view", "file": back["file"] }), &rpc);
        assert_eq!(v["available"], "5.00000000");
        assert_eq!(v["address"], normal.address(0));
        let w = Wallet::from_text(back["file"].as_str().unwrap(), "regtest").unwrap();
        assert_eq!(w.given().len(), 1);
    }

    #[test]
    fn bad_requests_do_not_panic() {
        for bad in [
            "",
            "{}",
            "[]",
            r#"{"network":"regtest","op":"view","file":"{}"}"#,
        ] {
            assert!(answer(bad).contains("error"), "{bad}");
        }
    }
}
