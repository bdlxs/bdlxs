//! La fenêtre : onglets, formulaires et barre d'état.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, RichText};
use monnaie::wallet::{format_amount, parse_amount};

use crate::engine::{now, CoinRow, Command, Config, Secret, SendState, View, WalletState};
use crate::look::{self, bad, good, gray, muted, warn};
use crate::own_node;
use crate::settings::Settings;
use monnaie::lang::{self, tr};

pub const LOGO: &[u8] = include_bytes!("../assets/bdlxs.png");

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Send,
    Receive,
    History,
    Mining,
}

pub struct App {
    settings: Settings,
    config: Config,
    view: Arc<Mutex<View>>,
    commands: Sender<Command>,
    tab: Tab,
    dest: String,
    amount: String,
    fee_rate: String,
    form_error: String,
    backup_path: String,
    show_backup: bool,
    /// Mot de passe tapé pour un envoi ou une adresse.
    password: Secret,
    show_password: bool,
    old_password: Secret,
    new_password: [Secret; 2],
    understood: bool,
    show_words: bool,
    /// Mots écrits sur papier : place à la vérification.
    written: bool,
    /// Heure d'affichage des mots déjà enregistrés.
    words_since: Option<f64>,
    answers: [Secret; 3],
    show_restore: bool,
    phrase: Secret,
    /// Envoi confirmé, réponse attendue.
    confirmed: bool,
    show_about: bool,
    /// Montants cachés dans la vue d'ensemble.
    masked: bool,
    custom_fee: bool,
    /// Adresse choisie dans la liste, et celle montrée en grand.
    address: Option<String>,
    shown_address: Option<String>,
    /// Montrer aussi les adresses vides.
    all_addresses: bool,
    /// Nombre d'adresses avant d'en demander une : la nouvelle est montrée à son arrivée.
    wait_address: Option<usize>,
    selected: Option<(String, u32, bool)>,
    details: Option<Move>,
    /// Filtres des transactions.
    when: usize,
    kind: usize,
    search: String,
    min_amount: String,
    qr: Option<(String, egui::TextureHandle)>,
}

/// Montant lisible : `61 600,00000000 BXL`, ou `61,600.00000000 BXL` en anglais.
fn coins(v: i64) -> String {
    let text = format_amount(v);
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    match lang::english() {
        true => format!("{}.{frac} BXL", out.replace('\u{a0}', ",")),
        false => format!("{out},{frac} BXL"),
    }
}

fn short(s: &str) -> String {
    match s.len() {
        0..=24 => s.to_string(),
        n => format!("{}…{}", &s[..12], &s[n - 8..]),
    }
}

/// La virgule française devient un point. En anglais elle sépare les milliers : `1,500` y serait
/// ambigu, donc refusé.
fn decimal_point(amount: &str) -> String {
    match lang::english() {
        true => amount.into(),
        false => amount.replace(',', "."),
    }
}

/// Texte des champs → envoi à préparer.
fn read_form(dest: &str, amount: &str, fee: &str) -> Result<Command, String> {
    let dest = dest.trim();
    if dest.is_empty() {
        return Err("Indiquez l'adresse du destinataire.".into());
    }
    monnaie::address::script_from_address(dest)
        .map_err(|_| "Cette adresse n'est pas une adresse BDLXS valable.".to_string())?;
    let amount: String = amount.chars().filter(|c| !c.is_whitespace()).collect();
    let amount = parse_amount(&decimal_point(&amount))
        .map_err(|_| "Montant à corriger, par exemple 1,5 (au plus 8 décimales).".to_string())?;
    let fee_rate = match fee.trim() {
        "" => None,
        t => Some(
            t.parse()
                .ok()
                .filter(|n| (1..=100_000).contains(n))
                .ok_or("Frais : un nombre entier à partir de 1, ou rien.")?,
        ),
    };
    Ok(Command::Prepare {
        dest: dest.into(),
        amount,
        fee_rate,
    })
}

fn default_backup_path() -> String {
    let home = std::env::home_dir().unwrap_or_else(|| ".".into());
    let file = home.join(format!("bdlxs-sauvegarde-{}.json", now()));
    file.display().to_string()
}

impl App {
    pub fn new(config: Config, view: Arc<Mutex<View>>, commands: Sender<Command>) -> App {
        App {
            settings: Settings::load(&config.datadir),
            config,
            view,
            commands,
            tab: Tab::Overview,
            dest: String::new(),
            amount: String::new(),
            fee_rate: String::new(),
            form_error: String::new(),
            backup_path: String::new(),
            show_backup: false,
            password: Secret::default(),
            show_password: false,
            old_password: Secret::default(),
            new_password: Default::default(),
            understood: false,
            show_words: false,
            written: false,
            words_since: None,
            answers: Default::default(),
            show_restore: false,
            phrase: Secret::default(),
            confirmed: false,
            show_about: false,
            masked: false,
            custom_fee: false,
            address: None,
            shown_address: None,
            all_addresses: false,
            wait_address: None,
            selected: None,
            details: None,
            when: 0,
            kind: 0,
            search: String::new(),
            min_amount: String::new(),
            qr: None,
        }
    }

    fn order(&self, c: Command) {
        // `busy` tout de suite : un double clic n'envoie pas deux commandes.
        self.view.lock().unwrap().busy = true;
        let _ = self.commands.send(c);
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let view = self.view.lock().unwrap().clone();
        let ready = view.wallet == WalletState::Ready;
        egui::Panel::top("menus").show(ui, |ui| self.menus(ui, &view));
        egui::Panel::top("onglets").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (tab, image, name, help) in [
                    (
                        Tab::Overview,
                        "overview",
                        "Vue d'ensemble",
                        "Le solde et les derniers mouvements",
                    ),
                    (
                        Tab::Send,
                        "send",
                        "Envoyer",
                        "Envoyer des BXL à une adresse",
                    ),
                    (
                        Tab::Receive,
                        "receive",
                        "Recevoir",
                        "Vos adresses, à donner pour être payé",
                    ),
                    (
                        Tab::History,
                        "history",
                        "Transactions",
                        "La liste des transactions",
                    ),
                    (
                        Tab::Mining,
                        "tx_mined",
                        "Miner",
                        "Votre pool : branchez vos mineurs sur cet ordinateur",
                    ),
                ] {
                    let image = look::icon(ui, image, 26.0);
                    let b = egui::Button::image_and_text(image, tr(name))
                        .selected(self.tab == tab)
                        .frame_when_inactive(self.tab == tab)
                        .min_size(egui::vec2(0.0, 38.0));
                    if ui.add_enabled(ready, b).on_hover_text(tr(help)).clicked() {
                        self.tab = tab;
                    }
                }
            });
            ui.add_space(3.0);
        });
        egui::Panel::bottom("etat").show(ui, |ui| self.status_bar(ui, &view));
        let frame = egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(12));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            self.notice(ui, &view);
            match &view.wallet {
                WalletState::Loading => {
                    ui.spinner();
                }
                WalletState::Missing => self.welcome(ui, &view),
                WalletState::Error(e) => {
                    ui.heading(tr("Portefeuille illisible"));
                    ui.colored_label(bad(ui), tr(e));
                    ui.label(tr("Rien n'a été modifié."));
                }
                WalletState::Ready => match self.tab {
                    Tab::Overview => self.overview(ui, &view),
                    Tab::Send => self.send(ui, &view),
                    Tab::Receive => self.receive(ui, &view),
                    Tab::History => self.history(ui, &view),
                    Tab::Mining => self.mining(ui, &view),
                },
            }
        });
        self.confirm_window(ui, &view);
        self.backup_window(ui, &view);
        self.password_window(ui, &view);
        self.words_window(ui, &view);
        self.restore_window(ui, &view);
        self.address_window(ui, &view);
        self.details_window(ui, &view);
        self.about_window(ui);
    }

    fn menus(&mut self, ui: &mut egui::Ui, view: &View) {
        let ready = view.wallet == WalletState::Ready;
        let missing = view.wallet == WalletState::Missing && !view.busy;
        let item = |ui: &mut egui::Ui, enabled: bool, text: &str| {
            ui.add_enabled(enabled, egui::Button::new(tr(text)))
                .clicked()
        };
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr("Fichier"), |ui| {
                if item(ui, missing, "Nouveau portefeuille") {
                    self.order(Command::CreateWallet);
                }
                if item(ui, missing, "Restaurer avec 24 mots…") {
                    self.show_restore = true;
                }
                ui.separator();
                if item(ui, ready, "Sauvegarder le portefeuille…") {
                    self.open_backup();
                }
                ui.separator();
                if item(ui, true, "Quitter") {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(tr("Réglages"), |ui| {
                let password = match view.has_password {
                    true => "Changer le mot de passe…",
                    false => "Chiffrer le portefeuille…",
                };
                if item(ui, ready, password) {
                    self.show_password = true;
                }
                if item(ui, ready, "Mes 24 mots…") {
                    self.show_words = true;
                }
                ui.separator();
                ui.checkbox(&mut self.masked, tr("Masquer les montants"));
                ui.separator();
                for (name, english) in [("Français", false), ("English", true)] {
                    if ui.radio(lang::english() == english, name).clicked() {
                        lang::set_english(english);
                        self.settings.english = Some(english);
                        self.settings.save(&self.config.datadir);
                    }
                }
            });
            ui.menu_button(tr("Aide"), |ui| {
                if item(ui, true, "À propos du portefeuille BDLXS") {
                    self.show_about = true;
                }
            });
        });
    }

    fn open_backup(&mut self) {
        self.backup_path = default_backup_path();
        self.show_backup = true;
    }

    fn status_bar(&self, ui: &mut egui::Ui, view: &View) {
        ui.horizontal(|ui| {
            let (state, height) = match &view.node {
                None => match view.own_node.as_deref() {
                    None => (Err("Nœud injoignable"), 0),
                    Some("") => (Err("Démarrage du nœud…"), 0),
                    Some(_) => (Err("Nœud arrêté"), 0),
                },
                Some(n) if n.peers == 0 && view.own_node.is_some() => {
                    (Err("Connexion au réseau BDLXS…"), n.height)
                }
                Some(n) if n.syncing => (Err("Synchronisation en cours"), n.height),
                Some(n) if n.peers == 0 => (Err("Aucun autre nœud connecté"), n.height),
                Some(n) => (Ok("À jour"), n.height),
            };
            match state {
                Ok(t) => ui.label(tr(t)),
                Err(t) => ui
                    .colored_label(bad(ui), t)
                    .on_hover_text(tr(match &view.node {
                        None => match view.own_node.as_deref() {
                            None => format!("{} : {}", self.config.rpc_addr, view.node_error),
                            Some("") => "Encore quelques secondes.".into(),
                            Some(why) => why.into(),
                        },
                        Some(_) => "Le solde affiché peut être ancien.".into(),
                    })),
            };
            if view.node.is_some() {
                ui.separator();
                ui.label(tr(format!("Bloc {height}")));
            }
            if view.busy {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (image, color, text) = match state {
                    Ok(_) => ("synced", good(ui), "Portefeuille à jour"),
                    Err(t) => ("warning", bad(ui), t),
                };
                ui.add(look::icon(ui, image, 18.0).tint(color))
                    .on_hover_text(tr(text));
                let peers = view.node.as_ref().map_or(0, |n| n.peers);
                let image = match peers {
                    0 => "connect0",
                    1..=3 => "connect1",
                    4..=6 => "connect2",
                    7..=9 => "connect3",
                    _ => "connect4",
                };
                ui.add(look::icon(ui, image, 18.0))
                    .on_hover_text(tr(match peers {
                        0 | 1 => format!("{peers} connexion au réseau BDLXS"),
                        p => format!("{p} connexions au réseau BDLXS"),
                    }));
                if view.wallet == WalletState::Ready {
                    let (image, text) = match view.has_words {
                        true => ("hd_enabled", "Ce portefeuille a ses 24 mots"),
                        false => ("hd_disabled", "Ce portefeuille n'a pas encore de 24 mots"),
                    };
                    ui.add(look::icon(ui, image, 18.0)).on_hover_text(tr(text));
                    let (image, text) = match view.has_password {
                        true => ("lock_closed", "Protégé par un mot de passe"),
                        false => ("lock_open", "Sans mot de passe"),
                    };
                    ui.add(look::icon(ui, image, 18.0)).on_hover_text(tr(text));
                }
                ui.label("BXL");
                if self.config.network != "main" {
                    ui.separator();
                    ui.colored_label(warn(ui), tr("Réseau de test : pièces sans valeur"));
                }
            });
        });
    }

    /// Résultat de la dernière action.
    fn notice(&mut self, ui: &mut egui::Ui, view: &View) {
        if let Some((ok, text)) = &view.notice {
            look::panel(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if look::icon_button(ui, "remove", "Masquer ce message").clicked() {
                            self.view.lock().unwrap().notice = None;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let (image, color) = match ok {
                                true => ("synced", good(ui)),
                                false => ("warning", bad(ui)),
                            };
                            ui.add(look::icon(ui, image, 18.0).tint(color));
                            ui.add(egui::Label::new(tr(text)).wrap());
                        });
                    });
                });
            });
        }
    }

    /// Ce qui reste à faire pour ne pas perdre ses pièces, le plus urgent d'abord.
    fn alerts(&mut self, ui: &mut egui::Ui, view: &View) {
        let uncovered = view.uncovered.unwrap_or(0);
        let mut todo: Vec<(String, Option<&str>)> = Vec::new();
        if !view.has_password {
            todo.push((
                "Pas de mot de passe : qui copie ce portefeuille peut le vider.".into(),
                Some("Mettre un mot de passe"),
            ));
        } else if !view.has_words {
            todo.push((
                "Pas encore de 24 mots : notés sur papier, ils permettent de retrouver ses pièces sans fichier."
                    .into(),
                Some("Créer mes 24 mots"),
            ));
        }
        if view.has_words && uncovered > 0 {
            let start = match view.words_cover_all {
                true => format!(
                    "{} viennent d'un autre portefeuille qui a les mêmes 24 mots.",
                    coins(uncovered)
                ),
                false => format!(
                    "{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre nouvelle \
                     adresse à vos mineurs.",
                    coins(uncovered)
                ),
            };
            todo.push(match view.movable > 0 {
                true => (start, Some("Les déplacer")),
                false => (
                    format!(
                        "{start} Le reste pourra être déplacé plus tard : envoi en attente, ou minage trop \
                         récent."
                    ),
                    None,
                ),
            });
        }
        // Une ancienne adresse vide peut encore être payée : le fichier reste nécessaire.
        if view.backup_needed && !view.words_cover_all {
            // Copie automatique en marche : rien à cliquer.
            let auto = view
                .auto_copy
                .is_some_and(|t| now().saturating_sub(t) < 86_400);
            todo.push(if auto { (
                "Portefeuille modifié : la copie automatique l'enregistre dans quelques minutes.".into(),
                None,
            ) } else { (
                "Sauvegarde à faire : sans elle, une panne de disque ferait perdre vos pièces."
                    .into(),
                Some("Sauvegarder maintenant"),
            ) });
        }
        for (text, button) in todo {
            let fill = match ui.visuals().dark_mode {
                true => Color32::from_rgb(0x4a, 0x3c, 0x1c),
                false => Color32::from_rgb(0xff, 0xee, 0xc2),
            };
            let frame = egui::Frame::new().fill(fill).corner_radius(3);
            frame
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(name) = button {
                                if ui
                                    .add_enabled(!view.busy, egui::Button::new(tr(name)))
                                    .clicked()
                                {
                                    match name {
                                        "Mettre un mot de passe" => self.show_password = true,
                                        "Créer mes 24 mots" => self.show_words = true,
                                        "Les déplacer" => self.order(Command::MoveCoins),
                                        _ => self.open_backup(),
                                    }
                                }
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(look::icon(ui, "warning", 18.0));
                                    ui.add(egui::Label::new(tr(text)).wrap());
                                },
                            );
                        });
                    });
                });
        }
    }

    fn password_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_password {
            return;
        }
        look::modal(ui, egui::Id::unique("mot de passe")).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading(tr(if view.has_password {
                "Changer le mot de passe"
            } else {
                "Protéger le portefeuille"
            }));
            ui.label(
                tr("Il sera demandé à chaque envoi. Voir le solde, recevoir et miner restent libres."));
            if view.has_password {
                password_field(ui, "Mot de passe actuel", &mut self.old_password);
            }
            let [new, again] = &mut self.new_password;
            password_field(ui, "Nouveau mot de passe", new);
            password_field(ui, "Le même, encore une fois", again);
            muted(
                ui,
                "Quatre ou cinq mots sans rapport entre eux font un bon mot de passe.",
            );
            ui.colored_label(
                warn(ui),
                tr("Oublié, personne ne peut le retrouver : vos pièces seraient perdues. Notez-le sur \
                 papier, à l'abri."));
            ui.checkbox(&mut self.understood, tr("J'ai compris et je l'ai noté"));
            let min = monnaie::walletlock::MIN_PASSWORD;
            let short = new.0.chars().count() < min;
            let same = *new.0 == *again.0;
            if !new.0.is_empty() && short {
                ui.colored_label(bad(ui), tr(format!("Au moins {min} caractères.")));
            } else if !again.0.is_empty() && !same {
                ui.colored_label(bad(ui), tr("Les deux mots de passe sont différents."));
            }
            ui.horizontal(|ui| {
                let can = !view.busy && self.understood && !short && same;
                let save = primary(ui, can, "Enregistrer le mot de passe").clicked();
                if save {
                    let old = std::mem::take(&mut self.old_password);
                    let new = std::mem::take(&mut self.new_password[0]);
                    self.order(Command::SetPassword { old, new });
                }
                if ui.button(tr("Annuler")).clicked() || save {
                    self.show_password = false;
                    self.old_password = Secret::default();
                    self.new_password = Default::default();
                    self.understood = false;
                }
            });
        });
    }

    fn welcome(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.heading(tr("Bienvenue"));
        ui.label(tr("Il n'y a pas encore de portefeuille dans ce dossier :"));
        ui.monospace(self.config.datadir.display().to_string());
        ui.label(tr(
            "Si vous en avez déjà un, fermez cette fenêtre et ouvrez-la sur son dossier.",
        ));
        ui.add_space(8.0);
        if primary(ui, !view.busy, "Créer un portefeuille").clicked() {
            self.order(Command::CreateWallet);
        }
        ui.add_space(4.0);
        let b = egui::Button::new(tr("Retrouver le mien avec 24 mots"));
        if ui.add_enabled(!view.busy, b).clicked() {
            self.show_restore = true;
        }
    }

    fn words_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_words {
            return;
        }
        look::modal(ui, egui::Id::unique("24 mots")).show(ui.ctx(), |ui| {
            ui.set_width(600.0);
            ui.heading(tr("Vos 24 mots"));
            let mut close = false;
            match &view.words {
                None if !view.has_password => {
                    ui.label(tr("Mettez d'abord un mot de passe : il protège aussi les 24 mots."));
                    ui.horizontal(|ui| {
                        if primary(ui, true, "Mettre un mot de passe").clicked() {
                            self.show_password = true;
                            close = true;
                        }
                        close |= cancel(ui, view);
                    });
                }
                None => {
                    ui.label(
                        tr("Écrits sur papier, ils permettent de retrouver vos pièces sans cet ordinateur ni \
                         aucun fichier."));
                    if !view.addresses.is_empty() && !view.words_cover_all {
                        ui.colored_label(
                            warn(ui),
                            tr("Ils ne couvrent que les nouvelles adresses. Pour les anciennes, gardez aussi \
                             une sauvegarde du fichier."));
                    }
                    ui.colored_label(warn(ui), tr("Personne ne doit les voir : ils donnent accès à tout."));
                    password_field(ui, "Mot de passe", &mut self.password);
                    if !view.words_error.is_empty() {
                        ui.colored_label(bad(ui), tr(&view.words_error));
                    }
                    ui.horizontal(|ui| {
                        let text = match view.has_words {
                            true => "Voir mes 24 mots",
                            false => "Créer mes 24 mots",
                        };
                        let can = !view.busy && !self.password.0.is_empty();
                        if primary(ui, can, text).clicked() {
                            let password = std::mem::take(&mut self.password);
                            self.order(Command::ShowWords(password));
                        }
                        let b = egui::Button::new(tr("Chercher plus loin"));
                        let b = |ui: &mut egui::Ui| ui.add_enabled(can, b);
                        if view.has_words
                            && b(ui)
                                .on_hover_text(tr("S'il manque des pièces après avoir tapé vos 24 mots"))
                                .clicked()
                        {
                            let password = std::mem::take(&mut self.password);
                            self.order(Command::SearchMore(password));
                            self.show_words = false;
                        }
                        close |= cancel(ui, view);
                    });
                }
                Some(w) if self.written && w.quiz.is_some() => {
                    ui.label(tr("Sur votre feuille, retrouvez ces trois mots."));
                    for (n, a) in w.quiz.unwrap().iter().zip(&mut self.answers) {
                        secret_field(ui, &format!("Mot n° {}", n + 1), a, false);
                    }
                    if !w.error.is_empty() {
                        ui.colored_label(bad(ui), tr(&w.error));
                    }
                    ui.horizontal(|ui| {
                        let can = !view.busy && self.answers.iter().all(|a| !a.0.is_empty());
                        if primary(ui, can, "Vérifier et enregistrer").clicked() {
                            let answers = std::mem::take(&mut self.answers);
                            self.order(Command::SaveWords(answers));
                        }
                        if ui.button(tr("Revoir les mots")).clicked() {
                            self.written = false;
                        }
                        close |= cancel(ui, view);
                    });
                }
                Some(w) => {
                    // Une fenêtre oubliée ne les montre pas toute la journée.
                    if w.quiz.is_none() {
                        let now = ui.input(|i| i.time);
                        let since = *self.words_since.get_or_insert(now);
                        close |= now - since > 180.0;
                        ui.ctx().request_repaint_after(std::time::Duration::from_secs(5));
                    }
                    ui.label(tr("Écrivez-les sur papier, dans l'ordre et avec leur numéro."));
                    ui.colored_label(warn(ui), tr("Ni photo, ni fichier, ni message."));
                    ui.add_space(6.0);
                    egui::Grid::new("mots")
                        .num_columns(4)
                        .spacing([28.0, 8.0])
                        .show(ui, |ui| {
                            for (i, word) in w.text.split(' ').enumerate() {
                                // Pas sélectionnables : rien à copier par mégarde.
                                let text = RichText::new(format!("{:>2}. {word}", i + 1));
                                let text = text.monospace().size(16.0);
                                ui.add(egui::Label::new(text).selectable(false));
                                if i % 4 == 3 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if w.quiz.is_none() {
                            close |= primary(ui, true, "Fermer").clicked();
                            return;
                        }
                        if primary(ui, true, "Je les ai écrits").clicked() {
                            self.written = true;
                        }
                        close |= cancel(ui, view);
                    });
                }
            }
            // Enregistrés : la réponse est dans le bandeau.
            let saved = self.written && view.words.is_none() && !view.busy;
            if close || saved {
                self.words_since = None;
                self.show_words = false;
                self.written = false;
                self.answers = Default::default();
                self.password = Secret::default();
                if close {
                    self.order(Command::HideWords);
                }
            }
        });
    }

    fn restore_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_restore {
            return;
        }
        look::modal(ui, egui::Id::unique("retrouver")).show(ui.ctx(), |ui| {
            ui.set_width(600.0);
            ui.heading(tr("Retrouver un portefeuille"));
            ui.label(tr(
                "Tapez vos 24 mots dans l'ordre, séparés par des espaces.",
            ));
            let label = ui.label(tr("Vos 24 mots"));
            let edit = egui::TextEdit::multiline(&mut *self.phrase.0);
            let field = ui.add(edit.desired_width(580.0).desired_rows(4));
            forget_history(ui, field.labelled_by(label.id).id);
            let words = monnaie::words::read(&self.phrase.0);
            let count = self.phrase.0.split_whitespace().count();
            match &words {
                Ok(_) => ui.colored_label(good(ui), tr("Ces 24 mots sont valables.")),
                Err(e) if count >= monnaie::words::COUNT => ui.colored_label(bad(ui), tr(e)),
                Err(_) => ui.label(tr(format!("{count} mots sur {}", monnaie::words::COUNT))),
            };
            ui.label(tr("Choisissez un mot de passe pour cet ordinateur."));
            let [new, again] = &mut self.new_password;
            password_field(ui, "Nouveau mot de passe", new);
            password_field(ui, "Le même, encore une fois", again);
            let min = monnaie::walletlock::MIN_PASSWORD;
            let short = new.0.chars().count() < min;
            let same = *new.0 == *again.0;
            if !new.0.is_empty() && short {
                ui.colored_label(bad(ui), tr(format!("Au moins {min} caractères.")));
            } else if !again.0.is_empty() && !same {
                ui.colored_label(bad(ui), tr("Les deux mots de passe sont différents."));
            }
            if let Some((false, e)) = &view.notice {
                ui.colored_label(bad(ui), tr(e));
            }
            ui.horizontal(|ui| {
                let can = !view.busy && words.is_ok() && !short && same;
                if primary(ui, can, "Retrouver mes pièces").clicked() {
                    // Gardés ici jusqu'à la réussite : le nœud peut répondre « attendez ».
                    let copy = |s: &Secret| Secret(s.0.clone());
                    self.order(Command::Restore {
                        words: copy(&self.phrase),
                        password: copy(&self.new_password[0]),
                    });
                }
                if ui.button(tr("Annuler")).clicked() || view.wallet == WalletState::Ready {
                    self.show_restore = false;
                    self.phrase = Secret::default();
                    self.new_password = Default::default();
                }
            });
        });
    }

    fn overview(&mut self, ui: &mut egui::Ui, view: &View) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.alerts(ui, view);
            let masked = self.masked;
            let amount = |v: i64| match masked {
                true => coins(v).replace(|c: char| c.is_ascii_digit(), "#"),
                false => coins(v),
            };
            let stale = view.node.as_ref().is_none_or(|n| n.syncing);
            let title = |ui: &mut egui::Ui, text: &str| {
                ui.horizontal(|ui| {
                    ui.heading(tr(text));
                    if stale {
                        ui.add(look::icon(ui, "warning", 18.0).tint(bad(ui))).on_hover_text(
                            tr("Le nœud n'est pas à jour ou ne répond pas : ces montants peuvent être anciens."));
                    }
                });
                ui.add_space(4.0);
            };
            ui.columns(2, |cols| {
                look::panel(&mut cols[0], |ui| {
                    ui.set_width(ui.available_width());
                    title(ui, "Soldes");
                    let line = |ui: &mut egui::Ui, name: &str, v: i64, help: &str| {
                        ui.horizontal(|ui| {
                            ui.label(tr(name)).on_hover_text(tr(help));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(look::bold(amount(v)));
                            });
                        });
                    };
                    line(ui, "Disponible :", view.available, "Ce que vous pouvez dépenser maintenant");
                    let fresh = |c: &&CoinRow| c.spendable && c.is_final == Some(false);
                    let fresh = view.coins.iter().filter(fresh).map(|c| c.value).sum::<i64>();
                    if fresh > 0 {
                        line(
                            ui,
                            "dont récent :",
                            fresh.min(view.available),
                            "Reçu il y a peu, pas encore définitif : une attaque du réseau peut encore l'annuler. Attendez avant de donner quelque chose en échange.",
                        );
                    }
                    line(
                        ui,
                        "En attente :",
                        view.returning,
                        "Ce qui vous revient de vos envois, au prochain bloc",
                    );
                    line(
                        ui,
                        "Immature :",
                        view.maturing,
                        &format!(
                            "Récompenses de minage : elles se dépensent après {} blocs",
                            maturity(view)
                        ),
                    );
                    ui.separator();
                    let total = view.available + view.returning + view.maturing;
                    line(ui, "Total :", total, "Tout ce que contient ce portefeuille");
                });
                look::panel(&mut cols[1], |ui| {
                    ui.set_width(ui.available_width());
                    title(ui, "Transactions récentes");
                    let rows = moves(view);
                    if rows.is_empty() {
                        muted(ui, "Aucune transaction pour l'instant.");
                    }
                    for m in rows.iter().take(6) {
                        if recent(ui, m, &amount(m.amount)).clicked() {
                            self.tab = Tab::History;
                            self.selected = Some(m.id());
                        }
                    }
                });
            });
        });
    }

    fn send(&mut self, ui: &mut egui::Ui, view: &View) {
        look::panel(ui, |ui| {
            ui.set_width(ui.available_width());
            let hint = format!(
                "Entrez une adresse BDLXS (par exemple {}1q…)",
                monnaie::params::chain().bech32_hrp
            );
            egui::Grid::new("envoi")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    let label = ui.label(tr("Payer à :"));
                    ui.horizontal(|ui| {
                        let width = ui.available_width() - 90.0;
                        let edit = egui::TextEdit::singleline(&mut self.dest).hint_text(tr(hint));
                        let field = ui.add(edit.desired_width(width)).labelled_by(label.id);
                        if look::icon_button(ui, "editpaste", "Coller l'adresse").clicked() {
                            self.dest.clear();
                            field.request_focus();
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                        }
                        if look::icon_button(ui, "remove", "Effacer l'adresse").clicked() {
                            self.dest.clear();
                        }
                    });
                    ui.end_row();
                    let label = ui.label(tr("Montant :"));
                    ui.horizontal(|ui| {
                        let edit = egui::TextEdit::singleline(&mut self.amount)
                            .hint_text(tr("0,00000000"));
                        ui.add(edit.desired_width(200.0)).labelled_by(label.id);
                        ui.label("BXL");
                    });
                    ui.end_row();
                });
        });
        look::panel(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                ui.label(look::bold(tr("Frais de transaction :")));
                ui.radio_value(&mut self.custom_fee, false, tr("Recommandés"));
                ui.radio_value(&mut self.custom_fee, true, tr("Personnalisés :"));
                let edit = egui::TextEdit::singleline(&mut self.fee_rate).hint_text("1");
                ui.add_enabled(self.custom_fee, edit.desired_width(70.0));
                ui.label(tr("unités par vB"));
            });
        });
        if !self.form_error.is_empty() {
            ui.colored_label(bad(ui), &self.form_error);
        }
        ui.horizontal(|ui| {
            let can = !view.busy && view.node.as_ref().is_some_and(|n| !n.syncing);
            if primary(ui, can, "Envoyer…").clicked() {
                let fee = if self.custom_fee {
                    self.fee_rate.as_str()
                } else {
                    ""
                };
                match read_form(&self.dest, &self.amount, fee) {
                    Ok(c) => {
                        self.form_error.clear();
                        self.order(c);
                    }
                    Err(e) => self.form_error = e,
                }
            }
            if ui.button(tr("Tout effacer")).clicked() {
                self.clear_form();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(look::bold(coins(view.available)));
                ui.label(tr("Solde :"));
            });
        });
        muted(
            ui,
            "Vous verrez les frais avant de confirmer. Rien ne part avant.",
        );
    }

    /// Pool solo sur le nœud de cette fenêtre.
    fn mining(&mut self, ui: &mut egui::Ui, view: &View) {
        look::panel(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading(tr("Votre pool solo"));
            ui.label(tr("Branchez vos mineurs sur cet ordinateur au lieu d'une pool sur Internet. La récompense \
                 entière va à l'adresse du mineur qui trouve le bloc."));
            if view.own_node.is_none() {
                ui.label(tr("Ce portefeuille utilise un nœud lancé à part : sa pool se règle avec ce nœud, pas ici."));
                return;
            }
            ui.add_space(4.0);
            if view.pool.is_some() {
                let text = "Pool en marche. Elle s'arrête quand vous fermez cette fenêtre.";
                ui.colored_label(good(ui), tr(text));
            } else {
                let can = view.node.as_ref().is_some_and(|n| !n.syncing);
                if primary(ui, can, "Démarrer ma pool").clicked() {
                    own_node::start_pool(&self.view);
                }
                if !can {
                    muted(ui, "Attendez que le nœud soit à jour.");
                }
            }
            if !view.pool_error.is_empty() {
                ui.colored_label(bad(ui), tr(&view.pool_error));
            }
            let text = tr("La démarrer à chaque ouverture du portefeuille");
            if ui.checkbox(&mut self.settings.pool, text).changed() {
                self.settings.save(&self.config.datadir);
            }
        });
        let Some(pool) = &view.pool else { return };
        let port = own_node::pool_port().to_string();
        look::panel(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading(tr("À régler dans le mineur"));
            let missing = |t: &str| (tr(t), false);
            let server = match &pool.lan {
                Some(ip) => (ip.clone(), true),
                None => missing("adresse de cet ordinateur introuvable"),
            };
            let user = match view.addresses.first() {
                Some(a) => (format!("{a}.bitaxe"), true),
                None => missing("créez d'abord une adresse dans « Recevoir »"),
            };
            egui::Grid::new("mineur")
                .num_columns(3)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for (name, (value, real)) in [
                        ("Serveur :", server),
                        ("Port :", (port.clone(), true)),
                        ("Utilisateur :", user),
                        ("Mot de passe :", ("x".to_string(), true)),
                    ] {
                        ui.label(look::bold(tr(name)));
                        ui.label(&value);
                        if real && look::icon_button(ui, "editcopy", "Copier").clicked() {
                            ui.ctx().copy_text(value);
                        }
                        ui.end_row();
                    }
                });
            muted(
                ui,
                "« bitaxe » est un nom au choix, pour reconnaître la machine.",
            );
            ui.label(tr(format!("Mineurs connectés : {}", pool.workers)));
            ui.label(tr(format!(
                "Blocs trouvés depuis l'ouverture : {}",
                pool.blocks
            )));
        });
        egui::CollapsingHeader::new(tr("Ouvrir à d'autres sur Internet")).show(ui, |ui| {
            ui.label(tr(format!(
                "Dans votre box, redirigez le port TCP {port} vers cet ordinateur, puis donnez votre \
                 adresse Internet. Votre adresse IP sera visible, et l'ordinateur doit rester allumé."
            )));
            ui.label(tr("Guide : pool avec un site, ou sans montrer son adresse"));
            ui.monospace("https://github.com/bdlxs/bdlxs/blob/master/docs/RUN-A-POOL.md");
        });
    }

    fn clear_form(&mut self) {
        self.dest.clear();
        self.amount.clear();
        self.fee_rate.clear();
        self.custom_fee = false;
        self.form_error.clear();
    }

    fn confirm_window(&mut self, ui: &mut egui::Ui, view: &View) {
        let Some(d) = &view.draft else {
            // Parti (ou peut-être parti) : le formulaire est vidé, pour ne pas payer deux fois.
            if !view.busy && std::mem::take(&mut self.confirmed) && !view.unsent {
                self.clear_form();
                self.tab = Tab::History;
            }
            return;
        };
        if !view.busy {
            self.confirmed = false;
        }
        look::modal(ui, egui::Id::unique("confirmer")).show(ui.ctx(), |ui| {
            ui.set_width(520.0);
            ui.heading(tr("Confirmer l'envoi"));
            ui.label(tr(if d.own {
                "Destinataire : votre propre adresse, les pièces restent à vous"
            } else {
                "Destinataire"
            }));
            ui.monospace(&d.dest);
            egui::Grid::new("montants")
                .num_columns(2)
                .spacing([40.0, 6.0])
                .show(ui, |ui| {
                    for (name, v) in [
                        ("Montant", d.amount),
                        ("Frais", d.fee),
                        ("Total", d.amount + d.fee),
                    ] {
                        ui.label(tr(name));
                        ui.label(look::bold(coins(v)));
                        ui.end_row();
                    }
                });
            ui.colored_label(
                warn(ui),
                tr("Un envoi ne peut pas être annulé. Vérifiez bien l'adresse."),
            );
            if view.has_password {
                password_field(ui, "Mot de passe", &mut self.password);
            }
            if !view.draft_error.is_empty() {
                ui.colored_label(bad(ui), tr(&view.draft_error));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let can = !view.busy && !(view.has_password && self.password.0.is_empty());
                if primary(ui, can, "Envoyer maintenant").clicked() {
                    let password = std::mem::take(&mut self.password);
                    self.order(Command::Confirm(password));
                    self.confirmed = true;
                }
                if ui
                    .add_enabled(!view.busy, egui::Button::new(tr("Annuler")))
                    .clicked()
                {
                    self.password = Secret::default();
                    self.order(Command::Cancel);
                }
            });
        });
    }

    fn receive(&mut self, ui: &mut egui::Ui, view: &View) {
        // L'adresse demandée est arrivée : on la montre.
        if !view.busy {
            if let Some(before) = self.wait_address.take() {
                if view.addresses.len() > before {
                    self.shown_address = view.addresses.first().cloned();
                }
            }
        }
        look::panel(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(tr("Donnez une adresse à la personne qui vous paie, ou à votre mineur. Une nouvelle par personne reste plus discret."));
            if view.has_password && view.pool_empty {
                ui.label(tr(
                    "Plus d'adresse d'avance : la suivante demande le mot de passe.",
                ));
                password_field(ui, "Mot de passe", &mut self.password);
            }
            if primary(ui, !view.busy, "Créer une nouvelle adresse de réception").clicked() {
                let password = std::mem::take(&mut self.password);
                self.wait_address = Some(view.addresses.len());
                self.order(Command::NewAddress(password));
            }
        });
        ui.add_space(4.0);
        // Les adresses vides encombrent : seules la plus récente et celles qui ont des pièces sont là.
        let mut held: HashMap<&str, i64> = HashMap::new();
        for c in &view.coins {
            *held.entry(c.address.as_str()).or_default() += c.value;
        }
        let all = view.addresses.iter().enumerate();
        let list: Vec<(usize, &String)> = all
            .filter(|(i, a)| self.all_addresses || *i == 0 || held.contains_key(a.as_str()))
            .collect();
        ui.horizontal(|ui| {
            ui.heading(tr("Vos adresses"));
            let hidden = view.addresses.len() - list.len();
            if hidden > 0 || self.all_addresses {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = match hidden {
                        0 => "Montrer aussi les adresses vides".to_string(),
                        n => format!("Montrer aussi les adresses vides ({n})"),
                    };
                    ui.checkbox(&mut self.all_addresses, tr(text));
                });
            }
        });
        let chosen = view
            .addresses
            .iter()
            .find(|a| Some(*a) == self.address.as_ref())
            .cloned();
        egui::Panel::bottom("actions adresses")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let on = chosen.is_some();
                    if ui
                        .add_enabled(on, egui::Button::new(tr("Montrer")))
                        .clicked()
                    {
                        self.shown_address = chosen.clone();
                    }
                    if ui
                        .add_enabled(on, egui::Button::new(tr("Copier l'adresse")))
                        .clicked()
                    {
                        ui.ctx().copy_text(chosen.clone().unwrap_or_default());
                    }
                    muted(
                        ui,
                        "Toutes vont dans ce portefeuille. Les anciennes marchent toujours.",
                    );
                });
            });
        let width = ui.available_width() - 14.0;
        let widths = [width - 340.0, 150.0, 190.0];
        ui.spacing_mut().item_spacing.y = 0.0;
        look::header(
            ui,
            &widths,
            &[
                ("Adresse", false),
                (if view.has_words { "24 mots" } else { "" }, false),
                ("Contient (BXL)", true),
            ],
        );
        let area = egui::ScrollArea::vertical().auto_shrink(false);
        area.show_rows(ui, look::ROW, list.len(), |ui, range| {
            for line in range {
                let (i, a) = list[line];
                let (text, color) = match (view.has_words, i < view.covered_addresses) {
                    (true, true) => ("couverte", good(ui)),
                    (true, false) => ("hors des 24 mots", warn(ui)),
                    _ => ("", gray(ui)),
                };
                let amount = held.get(a.as_str()).copied().unwrap_or(0);
                let cells = [
                    look::Cell(a.clone(), ui.visuals().text_color(), false),
                    look::Cell(tr(text), color, false),
                    look::Cell(
                        coins(amount).replace(" BXL", ""),
                        ui.visuals().text_color(),
                        true,
                    ),
                ];
                let r = look::row(ui, line, chosen.as_ref() == Some(a), None, &widths, &cells);
                if r.clicked() {
                    self.address = Some(a.clone());
                }
                if r.double_clicked() {
                    self.shown_address = Some(a.clone());
                }
                r.context_menu(|ui| {
                    if ui.button(tr("Copier l'adresse")).clicked() {
                        ui.ctx().copy_text(a.clone());
                    }
                });
            }
        });
    }

    fn address_window(&mut self, ui: &mut egui::Ui, view: &View) {
        let Some(address) = self.shown_address.clone() else {
            return;
        };
        let place = view.addresses.iter().position(|a| *a == address);
        look::modal(ui, egui::Id::unique("adresse")).show(ui.ctx(), |ui| {
            ui.set_width(480.0);
            ui.vertical_centered(|ui| {
                ui.heading(tr("Votre adresse de réception"));
                let qr = self.qr(ui.ctx(), &address);
                ui.image((qr, egui::vec2(260.0, 260.0)));
                ui.add(egui::Label::new(look::bold(&address)).wrap());
                if view.has_words && place.is_some_and(|i| i >= view.covered_addresses) {
                    ui.colored_label(warn(ui), tr("Vos 24 mots ne couvrent pas cette adresse : prenez-en plutôt une nouvelle."));
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if primary(ui, true, "Copier").clicked() {
                    ui.ctx().copy_text(address.clone());
                }
                if ui.button(tr("Fermer")).clicked() {
                    self.shown_address = None;
                }
            });
        });
    }

    fn qr(&mut self, ctx: &egui::Context, address: &str) -> egui::TextureId {
        if self.qr.as_ref().is_none_or(|(a, _)| a != address) {
            let code = qrcode::QrCode::new(address).expect("une adresse tient dans un code QR");
            let (n, quiet) = (code.width(), 4);
            let mut image = egui::ColorImage::filled([n + 2 * quiet; 2], Color32::WHITE);
            for (i, c) in code.to_colors().into_iter().enumerate() {
                if c == qrcode::Color::Dark {
                    image[(i % n + quiet, i / n + quiet)] = Color32::BLACK;
                }
            }
            let texture = ctx.load_texture("qr", image, egui::TextureOptions::NEAREST);
            self.qr = Some((address.to_string(), texture));
        }
        self.qr.as_ref().unwrap().1.id()
    }

    fn history(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.horizontal(|ui| {
            let choose = |ui: &mut egui::Ui, id: &str, value: &mut usize, names: &[&str]| {
                let combo = egui::ComboBox::from_id_salt(id)
                    .selected_text(tr(names[*value]))
                    .width(120.0);
                combo.show_ui(ui, |ui| {
                    for (i, name) in names.iter().enumerate() {
                        ui.selectable_value(value, i, tr(*name));
                    }
                });
            };
            choose(
                ui,
                "quand",
                &mut self.when,
                &[
                    "Toutes les dates",
                    "Aujourd'hui",
                    "Ce mois-ci",
                    "Cette année",
                ],
            );
            choose(
                ui,
                "type",
                &mut self.kind,
                &["Tous les types", "Reçu", "Envoyé", "Miné"],
            );
            let width = ui.available_width() - 158.0;
            let edit = egui::TextEdit::singleline(&mut self.search);
            ui.add(
                edit.hint_text(tr("Chercher une adresse ou un identifiant"))
                    .desired_width(width),
            );
            let edit = egui::TextEdit::singleline(&mut self.min_amount);
            ui.add(
                edit.hint_text(tr("Montant minimum"))
                    .desired_width(f32::INFINITY),
            );
        });
        let min = parse_amount(&decimal_point(self.min_amount.trim())).unwrap_or(0);
        let search = self.search.trim();
        let mut rows = moves(view);
        rows.retain(|m| {
            let day = ["", "%F", "%Y-%m", "%Y"][self.when];
            (self.when == 0 || m.time.is_some_and(|t| look::same(day, t, now())))
                && (self.kind == 0 || self.kind == m.kind as usize)
                && (m.address.contains(search) || m.txid.contains(search))
                && m.amount.abs() >= min
        });
        let chosen = rows.iter().find(|m| Some(m.id()) == self.selected).cloned();
        egui::Panel::bottom("actions transactions")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let on = chosen.is_some();
                    if ui
                        .add_enabled(on, egui::Button::new(tr("Détails…")))
                        .clicked()
                    {
                        self.details = chosen.clone();
                    }
                    if ui
                        .add_enabled(on, egui::Button::new(tr("Copier l'identifiant")))
                        .clicked()
                    {
                        ui.ctx()
                            .copy_text(chosen.as_ref().map_or(String::new(), |m| m.txid.clone()));
                    }
                    if let Some(m) = chosen
                        .as_ref()
                        .filter(|m| m.sent == Some(SendState::Waiting))
                    {
                        self.resend(ui, view, m);
                    }
                    muted(
                        ui,
                        "Les pièces reçues puis dépensées ne sont plus dans cette liste.",
                    );
                });
            });
        let width = ui.available_width() - 14.0;
        let widths = [
            36.0,
            140.0,
            150.0,
            width - 36.0 - 140.0 - 150.0 - 170.0,
            170.0,
        ];
        let titles = [
            ("", false),
            ("Date", false),
            ("Type", false),
            ("Adresse", false),
            ("Montant (BXL)", true),
        ];
        ui.spacing_mut().item_spacing.y = 0.0;
        look::header(ui, &widths, &titles);
        if rows.is_empty() {
            ui.add_space(8.0);
            muted(ui, "Aucune transaction à montrer.");
        }
        let area = egui::ScrollArea::vertical().auto_shrink(false);
        area.show_rows(ui, look::ROW, rows.len(), |ui, range| {
            for i in range {
                let m = &rows[i];
                let text = ui.visuals().text_color();
                let color = if m.settled() { text } else { gray(ui) };
                let red = if m.amount < 0 { bad(ui) } else { color };
                let amount = coins(m.amount).replace(" BXL", "");
                let cells = [
                    look::Cell(String::new(), color, false),
                    look::Cell(m.time.map_or(String::new(), look::date), color, false),
                    look::Cell(tr(m.name()), color, false),
                    look::Cell(m.address.clone(), color, false),
                    look::Cell(
                        if m.settled() {
                            amount
                        } else {
                            format!("[{amount}]")
                        },
                        red,
                        true,
                    ),
                ];
                let selected = Some(m.id()) == self.selected;
                let icon = Some((m.status_icon(), color));
                let r =
                    look::row(ui, i, selected, icon, &widths, &cells).on_hover_text(tr(m.status()));
                if r.clicked() || r.secondary_clicked() {
                    self.selected = Some(m.id());
                }
                if r.double_clicked() {
                    self.details = Some(m.clone());
                }
                r.context_menu(|ui| {
                    for (name, value) in [
                        ("Copier l'adresse", &m.address),
                        ("Copier le montant", &format_amount(m.amount.abs())),
                        ("Copier l'identifiant de la transaction", &m.txid),
                    ] {
                        if ui.button(tr(name)).clicked() {
                            ui.ctx().copy_text(value.clone());
                        }
                    }
                    if ui.button(tr("Détails de la transaction")).clicked() {
                        self.details = Some(m.clone());
                    }
                });
            }
        });
    }

    fn resend(&self, ui: &mut egui::Ui, view: &View, m: &Move) {
        let b = ui
            .add_enabled(!view.busy, egui::Button::new(tr("Renvoyer")))
            .on_hover_text(tr(
                "Le donner de nouveau au nœud, s'il tarde à être confirmé",
            ));
        if b.clicked() {
            self.order(Command::Resend(m.txid.clone()));
        }
    }

    fn details_window(&mut self, ui: &mut egui::Ui, view: &View) {
        let Some(m) = self.details.clone() else {
            return;
        };
        // L'état a pu changer depuis l'ouverture.
        let m = moves(view)
            .into_iter()
            .find(|n| n.id() == m.id())
            .unwrap_or(m);
        look::modal(ui, egui::Id::unique("details")).show(ui.ctx(), |ui| {
            ui.set_width(620.0);
            ui.heading(tr("Détails de la transaction"));
            egui::Grid::new("details").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                let mut lines = vec![
                    ("État :", m.status()),
                    ("Date :", m.time.map_or("pas encore connue".into(), look::date)),
                    ("Type :", m.name().to_string()),
                    ("Adresse :", m.address.clone()),
                ];
                if m.sent.is_some() {
                    lines.push(("Frais :", coins(-m.fee)));
                    lines.push(("Total :", coins(m.amount)));
                } else {
                    lines.push(("Montant :", coins(m.amount)));
                }
                lines.push(("Identifiant :", m.txid.clone()));
                for (name, value) in lines {
                    ui.label(look::bold(tr(name)));
                    ui.add(egui::Label::new(tr(value)).wrap());
                    ui.end_row();
                }
            });
            if m.sent == Some(SendState::Likely) {
                ui.colored_label(
                    warn(ui),
                    tr("Ses pièces sont dépensées, sans doute par cet envoi, mais rien ne le prouve d'ici. \
                     Demandez au destinataire avant de le refaire."));
            }
            if primary(ui, true, "Fermer").clicked() {
                self.details = None;
            }
        });
    }

    fn about_window(&mut self, ui: &mut egui::Ui) {
        if !self.show_about {
            return;
        }
        look::modal(ui, egui::Id::unique("a propos")).show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                ui.add(look::icon(ui, "logo", 96.0));
                ui.vertical(|ui| {
                    ui.heading(tr(concat!("Portefeuille BDLXS ", env!("CARGO_PKG_VERSION"))));
                    ui.label(tr("Copyright © 2026 The BDLXS developers"));
                    ui.label(
                        tr("Logiciel libre, licence MIT, fourni sans garantie. Présentation et icônes reprises de \
                         Bitcoin Core (The Bitcoin Core developers ; icônes Typicons de Stephen Hutchings)."));
                });
            });
            if primary(ui, true, "Fermer").clicked() {
                self.show_about = false;
            }
        });
    }

    fn backup_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_backup {
            return;
        }
        look::modal(ui, egui::Id::unique("sauvegarde")).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading(tr("Sauvegarder le portefeuille"));
            ui.label(tr("Copiez-le sur une clé USB, gardée ailleurs que près de l'ordinateur."));
            muted(ui, "Sur le même disque que le portefeuille, une panne détruirait les deux.");
            if view.has_password {
                ui.label(tr("Le même mot de passe la protège : sans lui, elle ne sert à rien."));
            } else {
                ui.colored_label(
                    warn(ui),
                    tr("Ce fichier n'est pas protégé par un mot de passe : qui l'a peut prendre vos pièces."));
            }
            if let Some(t) = view.auto_copy {
                let text = format!("Copie automatique sur un autre ordinateur : dernière le {}.", look::date(t));
                ui.colored_label(good(ui), tr(text));
            }
            let label = ui.label(tr("Fichier à créer"));
            ui.add(egui::TextEdit::singleline(&mut self.backup_path).desired_width(540.0))
                .labelled_by(label.id);
            ui.horizontal(|ui| {
                let can = !view.busy && std::path::Path::new(self.backup_path.trim()).is_absolute();
                if primary(ui, can, "Enregistrer la copie").clicked() {
                    self.order(Command::Backup(self.backup_path.trim().into()));
                    self.show_backup = false;
                }
                if ui.button(tr("Annuler")).clicked() {
                    self.show_backup = false;
                }
            });
        });
    }
}

fn password_field(ui: &mut egui::Ui, name: &str, text: &mut Secret) {
    secret_field(ui, name, text, true);
}

fn secret_field(ui: &mut egui::Ui, name: &str, text: &mut Secret, hidden: bool) {
    let label = ui.label(tr(name));
    let edit = egui::TextEdit::singleline(&mut *text.0).password(hidden);
    let field = ui.add(edit.desired_width(360.0)).labelled_by(label.id);
    forget_history(ui, field.id);
}

/// Sans historique : sinon Ctrl+Z ferait revenir un secret déjà effacé.
fn forget_history(ui: &egui::Ui, field: egui::Id) {
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field) {
        state.clear_undoer();
        egui::TextEdit::store_state(ui.ctx(), field, state);
    }
}

/// Bouton principal, au contour marqué.
fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let line = egui::Stroke::new(1.5, ui.visuals().hyperlink_color);
    ui.add_enabled(enabled, egui::Button::new(tr(text)).stroke(line))
}

/// Éteint pendant un travail : on ne saurait pas s'il est fait ou annulé.
fn cancel(ui: &mut egui::Ui, view: &View) -> bool {
    ui.add_enabled(!view.busy, egui::Button::new(tr("Annuler")))
        .clicked()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Received = 1,
    Sent = 2,
    Mined = 3,
}

/// Une ligne de la liste des transactions.
#[derive(Clone)]
struct Move {
    kind: Kind,
    time: Option<u64>,
    address: String,
    /// Négatif pour un envoi, frais compris.
    amount: i64,
    fee: i64,
    txid: String,
    vout: u32,
    confirmations: u32,
    spendable: bool,
    is_final: Option<bool>,
    /// Confirmations qu'une récompense de minage attend.
    maturity: u32,
    sent: Option<SendState>,
    /// Envoi vers une adresse de ce portefeuille.
    own: bool,
}

impl Move {
    fn id(&self) -> (String, u32, bool) {
        (self.txid.clone(), self.vout, self.sent.is_some())
    }

    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Received => "Reçu avec",
            Kind::Sent if self.own => "Paiement à vous-même",
            Kind::Sent => "Envoyé à",
            Kind::Mined => "Miné",
        }
    }

    fn icon(&self) -> &'static str {
        match self.kind {
            Kind::Received => "tx_input",
            Kind::Sent if self.own => "tx_inout",
            Kind::Sent => "tx_output",
            Kind::Mined => "tx_mined",
        }
    }

    fn settled(&self) -> bool {
        self.sent
            .map_or(self.spendable, |s| s == SendState::Confirmed)
    }

    fn status(&self) -> String {
        match self.sent {
            Some(SendState::Waiting) => return "En attente du prochain bloc".into(),
            Some(SendState::Confirmed) => return "Confirmé".into(),
            Some(SendState::Likely) => return "À vérifier".into(),
            None => {}
        }
        let n = self.confirmations;
        let count = if n < 2 {
            format!("{n} confirmation")
        } else {
            format!("{n} confirmations")
        };
        match self.spendable {
            true if self.is_final == Some(true) => format!("Définitif ({count})"),
            true if self.is_final == Some(false) => {
                format!("Récent ({count}) : peut encore être annulé")
            }
            true => format!("Confirmé ({count})"),
            false => format!("Immature ({count} sur {})", self.maturity),
        }
    }

    fn status_icon(&self) -> &'static str {
        const CLOCKS: [&str; 5] = ["clock1", "clock2", "clock3", "clock4", "clock5"];
        match self.sent {
            Some(SendState::Waiting) => return "transaction0",
            Some(SendState::Confirmed) => return "transaction2",
            Some(SendState::Likely) => return "warning",
            None => {}
        }
        let n = self.confirmations as usize;
        match self.spendable {
            true if self.is_final.unwrap_or(n > 5) => "transaction2",
            true => CLOCKS[n.saturating_sub(1).min(4)],
            false => CLOCKS[(n * 5 / self.maturity as usize).min(4)],
        }
    }
}

/// Blocs qu'une récompense de minage attend, au bloc où en est le nœud.
fn maturity(view: &View) -> u32 {
    let height = view.node.as_ref().map_or(0, |n| n.height as u32);
    monnaie::params::coinbase_maturity(height + 1)
}

/// Envois et pièces, les plus récents d'abord. Ce qu'un envoi a rendu n'est pas un paiement reçu.
fn moves(view: &View) -> Vec<Move> {
    let mine: HashSet<&str> = view.sent.iter().map(|s| s.txid.as_str()).collect();
    let own: HashSet<&str> = view.addresses.iter().map(String::as_str).collect();
    let mut rows: Vec<Move> = view
        .sent
        .iter()
        .map(|s| {
            let own = own.contains(s.dest.as_str());
            Move {
                kind: Kind::Sent,
                time: Some(s.time),
                address: s.dest.clone(),
                amount: -(s.fee + if own { 0 } else { s.amount }),
                fee: s.fee,
                txid: s.txid.clone(),
                vout: 0,
                confirmations: 0,
                spendable: true,
                is_final: None,
                maturity: maturity(view),
                sent: Some(s.state),
                own,
            }
        })
        .collect();
    let coins = view
        .coins
        .iter()
        .filter(|c| !mine.contains(c.txid.as_str()));
    rows.extend(coins.map(|c| Move {
        kind: if c.coinbase {
            Kind::Mined
        } else {
            Kind::Received
        },
        time: c.time,
        address: c.address.clone(),
        amount: c.value,
        fee: 0,
        txid: c.txid.clone(),
        vout: c.vout,
        confirmations: c.confirmations,
        spendable: c.spendable,
        is_final: c.is_final,
        maturity: maturity(view),
        sent: None,
        own: false,
    }));
    // Heure pas encore lue : un bloc par minute, pour rester à peu près à sa place.
    let now = now();
    rows.sort_by_key(|m| {
        let guess = now.saturating_sub(60 * u64::from(m.confirmations));
        std::cmp::Reverse(m.time.unwrap_or(guess))
    });
    rows
}

/// Transaction de la vue d'ensemble : icône, date et montant, puis adresse.
fn recent(ui: &mut egui::Ui, m: &Move, amount: &str) -> egui::Response {
    let size = egui::vec2(ui.available_width(), 46.0);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    if r.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    }
    let color = if m.settled() {
        ui.visuals().text_color()
    } else {
        gray(ui)
    };
    let square =
        egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 6.0), egui::Vec2::splat(34.0));
    look::paint_icon(ui, m.icon(), square, color);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let left = rect.left() + 48.0;
    let (top, bottom) = (rect.top() + 13.0, rect.bottom() - 12.0);
    let date = m.time.map_or(String::new(), look::date);
    painter.text(
        egui::pos2(left, top),
        egui::Align2::LEFT_CENTER,
        date,
        font.clone(),
        color,
    );
    let red = if m.amount < 0 { bad(ui) } else { color };
    let plus = if m.amount < 0 { "" } else { "+" };
    let amount = if m.settled() {
        format!("{plus}{amount}")
    } else {
        format!("[{plus}{amount}]")
    };
    let right = egui::pos2(rect.right() - 4.0, top);
    painter.text(
        right,
        egui::Align2::RIGHT_CENTER,
        &amount,
        font.clone(),
        red,
    );
    painter.text(
        egui::pos2(left, bottom),
        egui::Align2::LEFT_CENTER,
        short(&m.address),
        font,
        gray(ui),
    );
    let text = format!("{} {amount} {}", tr(m.name()), tr(m.status()));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    r.on_hover_text(tr(m.status()))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::{client, config, node, temp_dir};
    use crate::engine::Engine;
    use egui_kittest::{kittest::Queryable, Harness};
    use monnaie::params::COIN;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn amounts_and_form() {
        monnaie::params::select(monnaie::params::Network::Regtest);
        assert_eq!(coins(61_600 * COIN), "61\u{a0}600,00000000 BXL");
        assert_eq!(coins(1), "0,00000001 BXL");
        let a = monnaie::address::p2wpkh_address(&[7; 20]);
        for good in ["1,5", "1.5", " 1,50 "] {
            let c = read_form(&a, good, "").unwrap();
            assert!(
                matches!(c, Command::Prepare { amount, fee_rate: None, .. } if amount == 3 * COIN / 2)
            );
        }
        for bad in ["", "0", "-1", "1,2,3", "1e3", "0,000000001", "abc"] {
            assert!(read_form(&a, bad, "").is_err(), "{bad}");
        }
        for fee in ["0", "-1", "1,5", "x"] {
            assert!(read_form(&a, "1", fee).is_err(), "{fee}");
        }
        assert!(read_form("bxl1qfaux", "1", "").is_err());
    }

    #[test]
    fn undo_never_brings_a_password_back() {
        let mut h = Harness::builder().build_ui_state(
            |ui, text: &mut Secret| password_field(ui, "Mot de passe", text),
            Secret::default(),
        );
        let field = |h: &Harness<Secret>| {
            let role = egui::accesskit::Role::PasswordInput;
            h.get_by_role(role).focus();
        };
        field(&h);
        h.step();
        for part in ["premier", "second"] {
            h.event(egui::Event::Text(part.into()));
            for _ in 0..90 {
                h.step(); // assez longtemps pour entrer dans l'historique
            }
        }
        assert_eq!(*h.state().0, "premiersecond");
        *h.state_mut() = Secret::default(); // envoyé
        h.step();
        field(&h);
        h.step();
        for _ in 0..3 {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
            h.step();
            assert!(h.state().0.is_empty(), "mot de passe revenu");
        }
    }

    /// Le formulaire reste rempli si rien n'est parti, et se vide sinon.
    #[test]
    fn form_is_kept_only_when_nothing_was_sent() {
        for unsent in [true, false] {
            let view = Arc::new(Mutex::new(View {
                wallet: WalletState::Ready,
                busy: true,
                ..Default::default()
            }));
            let conf = config(std::path::Path::new("/nulle-part"), "127.0.0.1:1");
            let mut app = App::new(conf, view.clone(), std::sync::mpsc::channel().0);
            (app.tab, app.confirmed) = (Tab::Send, true);
            app.amount = "2,5".into();
            let mut h = Harness::builder()
                .with_context_setup(look::set_style)
                .build_ui_state(|ui, app: &mut App| app.draw(ui), app);
            h.step();
            assert_eq!(h.state().amount, "2,5", "réponse pas encore connue");
            {
                let mut v = view.lock().unwrap();
                (v.busy, v.unsent) = (false, unsent);
            }
            h.step();
            assert_eq!(h.state().amount.is_empty(), !unsent);
            assert!((h.state().tab == Tab::History) != unsent);
        }
    }

    /// Clics d'un bout à l'autre, avec un vrai nœud.
    #[test]
    fn create_receive_and_send_by_clicking() {
        let dir = temp_dir("clics");
        let addr = node(&dir.join("noeud"));
        let elsewhere = monnaie::address::p2wpkh_address(&[7; 20]);
        let view = Arc::new(Mutex::new(View::default()));
        let (sender, commands) = std::sync::mpsc::channel();
        let conf = config(&dir, &addr);
        let engine = Engine::new(conf.clone(), Box::new(client(&addr)), view.clone());
        std::thread::spawn(move || engine.run(commands, || {}));
        let app = App::new(conf, view.clone(), sender);
        let mut h = Harness::builder()
            .with_size([880.0, 600.0])
            .with_context_setup(look::set_style)
            .build_ui_state(|ui, app: &mut App| app.draw(ui), app);
        let wait = |h: &mut Harness<App>, what: &str, ok: &dyn Fn(&View) -> bool| {
            for _ in 0..2400 {
                h.step();
                let v = h.state().view.lock().unwrap().clone();
                if !v.busy && ok(&v) {
                    h.step();
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("jamais vu : {what}");
        };
        wait(&mut h, "nœud", &|v| v.node.is_some());
        h.get_by_label("Créer un portefeuille").click();
        wait(&mut h, "portefeuille", &|v| v.wallet == WalletState::Ready);
        h.get_by_label("Recevoir").click();
        h.step();
        h.step();
        h.get_by_label("Créer une nouvelle adresse de réception")
            .click();
        wait(&mut h, "adresse", &|v| v.addresses.len() == 1);
        let mine = view.lock().unwrap().addresses[0].clone();
        for (n, to) in [(1, &mine), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        wait(&mut h, "solde", &|v| v.available > 0);

        h.get_by_label("Votre adresse de réception");
        h.get_by_label("Fermer").click();
        h.run_steps(6);
        h.get_by_label("Envoyer").click();
        h.step();
        h.step();
        h.state_mut().dest = elsewhere.clone();
        h.state_mut().amount = "2,5".into();
        h.step();
        h.get_by_label("Envoyer…").click();
        wait(&mut h, "confirmation", &|v| v.draft.is_some());
        assert!(view.lock().unwrap().sent.is_empty());
        h.get_by_label("Annuler").click();
        wait(&mut h, "annulation", &|v| v.draft.is_none());

        // Mot de passe, puis envoi : une faute de frappe d'abord.
        let secret = |s: &str| Secret(monnaie::walletlock::Password::new(s.into()));
        h.get_by_label("Vue d'ensemble").click();
        h.step();
        h.step();
        h.get_by_label("Mettre un mot de passe").click();
        h.step();
        h.step();
        h.get_by_label("Protéger le portefeuille");
        h.state_mut().new_password = [secret("mot de passe 1"), secret("mot de passe 2")];
        h.state_mut().understood = true;
        h.step();
        h.get_by_label("Les deux mots de passe sont différents.");
        h.get_by_label("Enregistrer le mot de passe").click(); // bouton éteint
        h.step();
        h.step();
        assert!(!view.lock().unwrap().busy && h.state().show_password);
        h.state_mut().new_password[1] = secret("mot de passe 1");
        h.step();
        h.get_by_label("Enregistrer le mot de passe").click();
        wait(&mut h, "mot de passe", &|v| v.has_password);
        assert!(h.state().new_password.iter().all(|p| p.0.is_empty()));
        h.get_by_label("Envoyer").click();
        h.step();
        h.step();
        h.get_by_label("Envoyer…").click();
        wait(&mut h, "confirmation", &|v| v.draft.is_some());
        h.state_mut().password = secret("faux");
        h.step();
        h.get_by_label("Envoyer maintenant").click();
        wait(&mut h, "refus", &|v| !v.draft_error.is_empty());
        assert!(!h.state().dest.is_empty(), "formulaire gardé");
        h.state_mut().password = secret("mot de passe 1");
        h.step();
        h.get_by_label("Envoyer maintenant").click();
        wait(&mut h, "envoi", &|v| v.sent.len() == 1);
        let s = view.lock().unwrap().clone();
        assert_eq!(
            (s.sent[0].amount, &s.sent[0].dest),
            (5 * COIN / 2, &elsewhere)
        );
        assert!(h.state().dest.is_empty());
        let sent = moves(&s).remove(0);
        assert_eq!(sent.amount, -5 * COIN / 2 - s.sent[0].fee);
        assert_eq!(sent.status(), "En attente du prochain bloc");
        h.state_mut().selected = Some(sent.id());
        h.step();
        h.get_by_label("Renvoyer");
        h.get_by_label("Détails…").click();
        h.step();
        h.step();
        h.run_steps(6); // la fenêtre prend d'abord sa taille
        h.get_by_label("Détails de la transaction");
        assert!(h.state().details.is_some());
        h.get_by_label("Fermer").click();
        h.run_steps(6);
        assert!(h.state().details.is_none());
        h.get_by_label("Vue d'ensemble").click();
        h.step();
        h.step();

        // 24 mots : créés, recopiés, avec une faute d'abord.
        h.get_by_label("Créer mes 24 mots").click();
        h.step();
        h.step();
        h.state_mut().password = secret("mot de passe 1");
        h.step();
        h.get_all_by_label("Créer mes 24 mots")
            .last()
            .unwrap()
            .click();
        wait(&mut h, "mots", &|v| v.words.is_some());
        let shown = view.lock().unwrap().words.clone().unwrap();
        let word = |n: usize| shown.text.split(' ').nth(n).unwrap();
        h.get_by_label(&format!(" 1. {}", word(0)));
        h.get_by_label("Je les ai écrits").click();
        h.step();
        h.step();
        assert!(h.query_by_label(&format!(" 1. {}", word(0))).is_none());
        h.state_mut().answers = [secret("faux"), secret("faux"), secret("faux")];
        h.step();
        h.get_by_label("Vérifier et enregistrer").click();
        wait(&mut h, "mauvais mots", &|v| {
            v.words.as_ref().is_some_and(|w| !w.error.is_empty())
        });
        assert!(!view.lock().unwrap().has_words);
        h.state_mut().answers = shown.quiz.unwrap().map(|n| secret(word(n)));
        h.step();
        h.get_by_label("Vérifier et enregistrer").click();
        wait(&mut h, "mots enregistrés", &|v| {
            v.has_words && v.words.is_none() && v.uncovered.is_some_and(|u| u > 0)
        });
        h.step();
        assert!(!h.state().show_words);
        let covered = view.lock().unwrap().addresses[0].clone();
        // Un seul bloc : au-delà de 200 à la suite, la difficulté du réseau d'essai s'envole.
        client(&addr).call("generate", json!([1, covered])).unwrap();

        // Autre ordinateur : un dossier vide, les mots, et les pièces reviennent.
        let dir2 = temp_dir("clics-retrouver");
        let view = Arc::new(Mutex::new(View::default()));
        let (sender, commands) = std::sync::mpsc::channel();
        let conf = config(&dir2, &addr);
        let engine = Engine::new(conf.clone(), Box::new(client(&addr)), view.clone());
        std::thread::spawn(move || engine.run(commands, || {}));
        let app = App::new(conf, view.clone(), sender);
        let mut h = Harness::builder()
            .with_size([880.0, 600.0])
            .with_context_setup(look::set_style)
            .build_ui_state(|ui, app: &mut App| app.draw(ui), app);
        wait(&mut h, "nœud", &|v| v.wallet == WalletState::Missing);
        h.get_by_label("Retrouver le mien avec 24 mots").click();
        h.step();
        h.step();
        h.state_mut().phrase = secret(&shown.text);
        h.state_mut().new_password = [secret("autre secret"), secret("autre secret")];
        h.step();
        h.get_by_label("Ces 24 mots sont valables.");
        h.get_by_label("Retrouver mes pièces").click();
        wait(&mut h, "retrouvé", &|v| v.maturing > 0);
        h.step();
        assert!(!h.state().show_restore && h.state().phrase.0.is_empty());
        let v = view.lock().unwrap().clone();
        assert_eq!((v.addresses[0].clone(), v.uncovered), (covered, Some(0)));
        let _ = std::fs::remove_dir_all(&dir2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
