//! Portefeuille graphique BDLXS. Présentation et icônes reprises de Bitcoin Core (licence MIT),
//! sans son code. Parle au RPC local d'un nœud `monnaie`.

mod app;
mod engine;
mod look;

use engine::{Config, Engine, View};
use monnaie::params::{self, Network};
use monnaie::rpc_client::{RpcClient, RpcConfig};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};

const USAGE: &str =
    "usage : bdlxs-wallet [--datadir DOSSIER] [--rpc IP:PORT] [--testnet|--regtest]";

fn parse_args(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let (mut datadir, mut rpc_addr) = (None, None);
    let mut network = Network::Main;
    let mut args = args;
    while let Some(a) = args.next() {
        if let Some(n) = Network::from_flag(&a) {
            network = n;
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
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME absent : donnez --datadir")?);
    let folder = match network {
        Network::Main => ".bdlxs",
        Network::Testnet => ".bdlxs-testnet",
        Network::Regtest => ".bdlxs-regtest",
    };
    Ok(Config {
        datadir: datadir.unwrap_or_else(|| home.join(folder)),
        rpc_addr: rpc_addr.unwrap_or_else(|| format!("127.0.0.1:{}", params::chain().rpc_port)),
        network: network.name(),
    })
}

fn main() {
    let result = parse_args(std::env::args().skip(1)).and_then(start);
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn start(config: Config) -> Result<(), String> {
    let dir = &config.datadir;
    std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))?;
    // Deux fenêtres sur le même portefeuille se marcheraient dessus.
    let lock = std::fs::File::create(dir.join("wallet-gui.lock"))
        .map_err(|e| format!("{} : {e}", dir.display()))?;
    lock.try_lock()
        .map_err(|_| "ce portefeuille est déjà ouvert dans une autre fenêtre")?;

    let view = Arc::new(Mutex::new(View::default()));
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
        title,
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
            std::thread::spawn(move || {
                engine::supervise(&shared, || {
                    let engine = Engine::new(conf, Box::new(rpc), Arc::clone(&shared));
                    engine.run(commands, || ctx.request_repaint())
                });
                ctx.request_repaint();
            });
            Ok(Box::new(app::App::new(config, view, sender)))
        }),
    )
    .map_err(|e| format!("fenêtre impossible à ouvrir : {e}"))
}
