//! Portefeuille graphique BDLXS. Présentation et icônes reprises de Bitcoin Core (licence MIT),
//! sans son code. Parle au RPC local d'un nœud `monnaie` : celui qui tourne déjà, ou le sien.

// Sans cela, Windows ouvre aussi une fenêtre noire.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod engine;
mod look;
mod own_node;
mod settings;

use engine::{Config, Engine, OwnNode, View};
use monnaie::lang::{self, tr};
use monnaie::params::{self, Network};
use monnaie::rpc_client::{RpcClient, RpcConfig};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};

const USAGE: &str =
    "usage : bdlxs-wallet [--datadir DOSSIER] [--rpc IP:PORT] [--node] [--testnet|--regtest]";

fn parse_args(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let (mut datadir, mut rpc_addr, mut own_node) = (None, None, false);
    let mut network = Network::Main;
    let mut args = args;
    while let Some(a) = args.next() {
        if let Some(n) = Network::from_flag(&a) {
            network = n;
            continue;
        }
        if a == "--node" {
            own_node = true;
            continue;
        }
        let mut value = || args.next().ok_or(format!("{a} attend une valeur\n{USAGE}"));
        match a.as_str() {
            "--datadir" => datadir = Some(PathBuf::from(value()?)),
            "--rpc" => rpc_addr = Some(value()?),
            _ => return Err(USAGE.into()),
        }
    }
    params::select(network);
    let home = PathBuf::from(
        std::env::home_dir().ok_or("dossier personnel introuvable : donnez --datadir")?,
    );
    let folder = match network {
        Network::Main => ".bdlxs",
        Network::Testnet => ".bdlxs-testnet",
        Network::Regtest => ".bdlxs-regtest",
    };
    // `--rpc` seul désigne un nœud précis : ne jamais en lancer un à sa place, même s'il ne répond
    // pas encore (service en train de redémarrer sur le même dossier).
    let own_node = match (own_node, &rpc_addr) {
        (true, _) => OwnNode::Always,
        (false, Some(_)) => OwnNode::Never,
        (false, None) => OwnNode::IfNone,
    };
    Ok(Config {
        own_node,
        datadir: datadir.unwrap_or_else(|| home.join(folder)),
        rpc_addr: rpc_addr.unwrap_or_else(|| format!("127.0.0.1:{}", params::chain().rpc_port)),
        network: network.name(),
    })
}

fn main() {
    lang::set_english(true);
    let result = parse_args(std::env::args().skip(1)).and_then(start);
    if let Err(e) = result {
        let e = tr(e);
        eprintln!("{e}");
        show_error(e);
        std::process::exit(1);
    }
}

/// Lancé d'un double clic, le programme n'a pas de terminal où écrire son erreur.
fn show_error(text: String) {
    let size = eframe::egui::ViewportBuilder::default().with_inner_size([460.0, 130.0]);
    let options = eframe::NativeOptions {
        viewport: size,
        ..Default::default()
    };
    let _ = eframe::run_ui_native(&tr("Portefeuille BDLXS"), options, move |ui, _| {
        eframe::egui::CentralPanel::default().show(ui, |ui| {
            ui.label(&text);
            ui.add_space(12.0);
            if ui.button(tr("Fermer")).clicked() {
                ui.ctx()
                    .send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            }
        });
    });
}

fn start(config: Config) -> Result<(), String> {
    let dir = &config.datadir;
    std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))?;
    // Deux fenêtres sur le même portefeuille se marcheraient dessus.
    let lock = std::fs::File::create(dir.join("wallet-gui.lock"))
        .map_err(|e| format!("{} : {e}", dir.display()))?;
    lock.try_lock()
        .map_err(|_| "ce portefeuille est déjà ouvert dans une autre fenêtre")?;

    if let Some(english) = settings::Settings::load(dir).english {
        lang::set_english(english);
    }

    let view = Arc::new(Mutex::new(View::default()));
    let start_node = match config.own_node {
        OwnNode::Always => true,
        OwnNode::Never => false,
        OwnNode::IfNone => !own_node::already_running(&config.rpc_addr),
    };
    if start_node {
        own_node::start(&config, &view)?;
    }
    let (sender, commands) = mpsc::channel();
    let icon = eframe::icon_data::from_png_bytes(app::LOGO).map_err(|e| e.to_string())?;
    let title = match config.network {
        "main" => "Portefeuille BDLXS",
        _ => "Portefeuille BDLXS (réseau de test)",
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_app_id("bdlxs-wallet")
            .with_inner_size([880.0, 600.0])
            .with_min_inner_size([760.0, 500.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        &tr(title),
        options,
        Box::new(move |cc| {
            look::set_style(&cc.egui_ctx);
            let rpc = RpcClient::new(RpcConfig {
                addr: config.rpc_addr.clone(),
                user: String::new(),
                pass: String::new(),
            });
            let ctx = cc.egui_ctx.clone();
            let (shared, conf) = (Arc::clone(&view), config.clone());
            let thread = std::thread::Builder::new().name(own_node::WALLET_THREAD.into());
            thread.spawn(move || {
                engine::supervise(&shared, || {
                    let engine = Engine::new(conf, Box::new(rpc), Arc::clone(&shared));
                    engine.run(commands, || ctx.request_repaint())
                });
                ctx.request_repaint();
            })?;
            Ok(Box::new(app::App::new(config, view, sender)))
        }),
    )
    .map_err(|e| format!("fenêtre impossible à ouvrir : {e}"))
}

#[cfg(test)]
mod tests {
    /// Tout texte français écrit dans la fenêtre a sa traduction.
    #[test]
    fn nothing_is_left_in_french() {
        const INTERNAL: &[&str] = &[
            "une adresse tient dans un code QR",
            "icône {name}",
            "icône intégrée",
            // Dans le terminal seulement, montrés tels quels, ou identiques en anglais.
            "nœud : {why}",
            "réglages : {e}",
            "(mot de passe)",
            "(24 mots)",
            "mot de passe",
            "Français",
            "{}.{frac} BXL",
            "{out},{frac} BXL",
            " BXL",
            "{:>2}. {word}",
            "actions adresses",
            "actions transactions",
            "a propos",
            "Copyright © 2026 The BDLXS developers",
            "{n} confirmation",
            "{n} confirmations",
            "{} {amount} {}",
        ];
        let missing = monnaie::lang::untranslated(
            &[
                include_str!("app.rs"),
                include_str!("engine.rs"),
                include_str!("look.rs"),
                include_str!("main.rs"),
                include_str!("own_node.rs"),
            ],
            INTERNAL,
        );
        assert!(missing.is_empty(), "sans traduction : {missing:#?}");
    }
}
