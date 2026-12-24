//! La fenêtre : onglets, formulaires et barre d'état.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, RichText};
use monnaie::wallet::{format_amount, parse_amount};

use crate::engine::{now, CoinRow, Command, Config, Secret, SendState, Sent, View, WalletState};

pub const LOGO: &[u8] = include_bytes!("../assets/bdlxs.png");
const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x8d, 0xff);
const GOOD: Color32 = Color32::from_rgb(0x5f, 0xc9, 0x8a);
const WARN: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x4c);
const BAD: Color32 = Color32::from_rgb(0xf0, 0x6b, 0x6b);
const MUTED: Color32 = Color32::from_rgb(0xa6, 0xad, 0xbb);
/// Pièces affichées au plus.
const MAX_ROWS: usize = 500;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Send,
    Receive,
    History,
}

pub struct App {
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
    logo: Option<egui::TextureHandle>,
    qr: Option<(String, egui::TextureHandle)>,
}

pub fn set_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(0x24, 0x28, 0x30);
    v.window_fill = Color32::from_rgb(0x2c, 0x31, 0x3b);
    v.extreme_bg_color = Color32::from_rgb(0x1a, 0x1d, 0x23);
    v.faint_bg_color = Color32::from_rgb(0x2a, 0x2f, 0x38);
    v.selection.bg_fill = Color32::from_rgb(0x2f, 0x5f, 0xb8);
    v.override_text_color = Some(Color32::from_rgb(0xf4, 0xf5, 0xf7));
    // Sans contour, une case vide se confond avec le fond.
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(0x6b, 0x74, 0x86));
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.window_margin = egui::Margin::same(18);
        for (kind, size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 15.0),
            (egui::TextStyle::Heading, 22.0),
            (egui::TextStyle::Monospace, 14.0),
            (egui::TextStyle::Small, 12.5),
        ] {
            if let Some(f) = s.text_styles.get_mut(&kind) {
                f.size = size;
            }
        }
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
    });
}

/// Montant lisible : `61 600,00000000 BXL`.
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
    format!("{out},{frac} BXL")
}

fn ago(time: u64) -> String {
    match now().saturating_sub(time) {
        s if s < 60 => "à l'instant".into(),
        s if s < 3600 => format!("il y a {} min", s / 60),
        s if s < 86_400 => format!("il y a {} h", s / 3600),
        s => format!("il y a {} j", s / 86_400),
    }
}

fn short(s: &str) -> String {
    match s.len() {
        0..=24 => s.to_string(),
        n => format!("{}…{}", &s[..12], &s[n - 8..]),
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
    let amount = parse_amount(&amount.replace(',', "."))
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
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{home}/bdlxs-sauvegarde-{}.json", now())
}

impl App {
    pub fn new(config: Config, view: Arc<Mutex<View>>, commands: Sender<Command>) -> App {
        App {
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
            logo: None,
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
        egui::Panel::top("onglets").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let logo = self.logo(ui.ctx());
                ui.image((logo, egui::vec2(34.0, 34.0)));
                for (tab, name) in [
                    (Tab::Overview, "Vue d'ensemble"),
                    (Tab::Send, "Envoyer"),
                    (Tab::Receive, "Recevoir"),
                    (Tab::History, "Transactions"),
                ] {
                    let text = RichText::new(name).size(16.0);
                    let b = ui.add_enabled(ready, egui::Button::selectable(self.tab == tab, text));
                    if b.clicked() {
                        self.tab = tab;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(ready, egui::Button::new("Sauvegarder"))
                        .clicked()
                    {
                        self.backup_path = default_backup_path();
                        self.show_backup = true;
                    }
                    let b = ui.add_enabled(ready, egui::Button::new("Mot de passe"));
                    if b.clicked() {
                        self.show_password = true;
                    }
                    let b = ui.add_enabled(ready, egui::Button::new("24 mots"));
                    if b.clicked() {
                        self.show_words = true;
                    }
                });
            });
            ui.add_space(6.0);
        });
        egui::Panel::bottom("etat").show(ui, |ui| self.status_bar(ui, &view));
        let frame =
            egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::symmetric(18, 8));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    self.banners(ui, &view);
                    match &view.wallet {
                        WalletState::Loading => {
                            ui.spinner();
                        }
                        WalletState::Missing => self.welcome(ui, &view),
                        WalletState::Error(e) => {
                            ui.heading("Portefeuille illisible");
                            ui.colored_label(BAD, e);
                            ui.label("Rien n'a été modifié.");
                        }
                        WalletState::Ready => match self.tab {
                            Tab::Overview => self.overview(ui, &view),
                            Tab::Send => self.send(ui, &view),
                            Tab::Receive => self.receive(ui, &view),
                            Tab::History => self.history(ui, &view),
                        },
                    }
                });
        });
        self.confirm_window(ui, &view);
        self.backup_window(ui, &view);
        self.password_window(ui, &view);
        self.words_window(ui, &view);
        self.restore_window(ui, &view);
    }

    fn logo(&mut self, ctx: &egui::Context) -> egui::TextureId {
        self.logo
            .get_or_insert_with(|| {
                let png = eframe::icon_data::from_png_bytes(LOGO).expect("logo intégré");
                let size = [png.width as usize, png.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &png.rgba);
                let options = egui::TextureOptions {
                    mipmap_mode: Some(egui::TextureFilter::Linear),
                    ..egui::TextureOptions::LINEAR
                };
                ctx.load_texture("logo", image, options)
            })
            .id()
    }

    fn status_bar(&self, ui: &mut egui::Ui, view: &View) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            match &view.node {
                None => {
                    let text = format!("Nœud injoignable ({})", self.config.rpc_addr);
                    ui.colored_label(BAD, text).on_hover_text(&view.node_error);
                }
                Some(n) => {
                    let (color, text) = match (n.syncing, n.peers) {
                        (true, _) => (WARN, "Synchronisation en cours"),
                        (false, 0) => (WARN, "Aucun autre nœud connecté"),
                        _ => (GOOD, "À jour"),
                    };
                    ui.colored_label(color, text);
                    ui.separator();
                    ui.label(format!("Bloc {}", n.height));
                    ui.separator();
                    ui.label(match n.peers {
                        0 | 1 => format!("{} connexion", n.peers),
                        p => format!("{p} connexions"),
                    });
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.config.network != "main" {
                    ui.colored_label(WARN, "Réseau de test : pièces sans valeur");
                }
                if view.busy {
                    ui.spinner();
                }
            });
        });
        ui.add_space(3.0);
    }

    fn banners(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.add_space(4.0);
        if let Some((ok, text)) = &view.notice {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(if *ok { GOOD } else { BAD }, text);
                if ui.small_button("Fermer").clicked() {
                    self.view.lock().unwrap().notice = None;
                }
            });
        }
        if view.wallet == WalletState::Ready && !view.has_password {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    WARN,
                    "Pas de mot de passe : qui copie ce portefeuille peut le vider.",
                );
                if ui.small_button("Mettre un mot de passe").clicked() {
                    self.show_password = true;
                }
            });
        }
        if view.wallet == WalletState::Ready && view.has_password && !view.has_words {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    WARN,
                    "Pas encore de 24 mots : notés sur papier, ils permettent de retrouver ses pièces sans fichier.",
                );
                if ui.small_button("Créer mes 24 mots").clicked() {
                    self.show_words = true;
                }
            });
        }
        let uncovered = view.uncovered.unwrap_or(0);
        if view.has_words && uncovered > 0 {
            ui.horizontal_wrapped(|ui| {
                let text = format!(
                    "{} sont sur d'anciennes adresses, que vos 24 mots ne couvrent pas. Donnez votre \
                     nouvelle adresse à vos mineurs.",
                    coins(uncovered)
                );
                ui.colored_label(WARN, text);
                if view.movable > 0 {
                    let b = egui::Button::new("Les déplacer").small();
                    if ui.add_enabled(!view.busy, b).clicked() {
                        self.order(Command::MoveCoins);
                    }
                } else {
                    muted(ui, "Le reste pourra l'être plus tard : envoi en attente, ou minage de moins de 100 blocs.");
                }
            });
        }
        // Une ancienne adresse vide peut encore être payée : le fichier reste nécessaire.
        let covered = view.words_cover_all;
        if view.wallet == WalletState::Ready && view.backup_needed && !covered {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    WARN,
                    "Sauvegarde à faire : sans elle, une panne de disque ferait perdre vos pièces.",
                );
                if ui.small_button("Sauvegarder maintenant").clicked() {
                    self.backup_path = default_backup_path();
                    self.show_backup = true;
                }
            });
        }
    }

    fn password_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_password {
            return;
        }
        egui::Modal::new(egui::Id::unique("mot de passe")).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading(if view.has_password {
                "Changer le mot de passe"
            } else {
                "Protéger le portefeuille"
            });
            ui.label(
                "Il sera demandé à chaque envoi. Voir le solde, recevoir et miner restent libres.",
            );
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
                WARN,
                "Oublié, personne ne peut le retrouver : vos pièces seraient perdues. Notez-le sur \
                 papier, à l'abri.",
            );
            ui.checkbox(&mut self.understood, "J'ai compris et je l'ai noté");
            let min = monnaie::walletlock::MIN_PASSWORD;
            let short = new.0.chars().count() < min;
            let same = *new.0 == *again.0;
            if !new.0.is_empty() && short {
                ui.colored_label(BAD, format!("Au moins {min} caractères."));
            } else if !again.0.is_empty() && !same {
                ui.colored_label(BAD, "Les deux mots de passe sont différents.");
            }
            ui.horizontal(|ui| {
                let can = !view.busy && self.understood && !short && same;
                let save = primary(ui, can, "Enregistrer le mot de passe").clicked();
                if save {
                    let old = std::mem::take(&mut self.old_password);
                    let new = std::mem::take(&mut self.new_password[0]);
                    self.order(Command::SetPassword { old, new });
                }
                if ui.button("Annuler").clicked() || save {
                    self.show_password = false;
                    self.old_password = Secret::default();
                    self.new_password = Default::default();
                    self.understood = false;
                }
            });
        });
    }

    fn welcome(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.heading("Bienvenue");
        ui.label("Il n'y a pas encore de portefeuille dans ce dossier :");
        ui.monospace(self.config.datadir.display().to_string());
        ui.label("Si vous en avez déjà un, fermez cette fenêtre et ouvrez-la sur son dossier.");
        ui.add_space(8.0);
        if primary(ui, !view.busy, "Créer un portefeuille").clicked() {
            self.order(Command::CreateWallet);
        }
        ui.add_space(4.0);
        let b = egui::Button::new("Retrouver le mien avec 24 mots");
        if ui.add_enabled(!view.busy, b).clicked() {
            self.show_restore = true;
        }
    }

    fn words_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_words {
            return;
        }
        egui::Modal::new(egui::Id::unique("24 mots")).show(ui.ctx(), |ui| {
            ui.set_width(600.0);
            ui.heading("Vos 24 mots");
            let mut close = false;
            match &view.words {
                None if !view.has_password => {
                    ui.label("Mettez d'abord un mot de passe : il protège aussi les 24 mots.");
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
                        "Écrits sur papier, ils permettent de retrouver vos pièces sans cet ordinateur ni \
                         aucun fichier.",
                    );
                    if !view.addresses.is_empty() && !view.words_cover_all {
                        ui.colored_label(
                            WARN,
                            "Ils ne couvrent que les nouvelles adresses. Pour les anciennes, gardez aussi \
                             une sauvegarde du fichier.",
                        );
                    }
                    ui.colored_label(WARN, "Personne ne doit les voir : ils donnent accès à tout.");
                    password_field(ui, "Mot de passe", &mut self.password);
                    if !view.words_error.is_empty() {
                        ui.colored_label(BAD, &view.words_error);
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
                        let b = egui::Button::new("Chercher plus loin");
                        let b = |ui: &mut egui::Ui| ui.add_enabled(can, b);
                        if view.has_words
                            && b(ui)
                                .on_hover_text("S'il manque des pièces après avoir tapé vos 24 mots")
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
                    ui.label("Sur votre feuille, retrouvez ces trois mots.");
                    for (n, a) in w.quiz.unwrap().iter().zip(&mut self.answers) {
                        secret_field(ui, &format!("Mot n° {}", n + 1), a, false);
                    }
                    if !w.error.is_empty() {
                        ui.colored_label(BAD, &w.error);
                    }
                    ui.horizontal(|ui| {
                        let can = !view.busy && self.answers.iter().all(|a| !a.0.is_empty());
                        if primary(ui, can, "Vérifier et enregistrer").clicked() {
                            let answers = std::mem::take(&mut self.answers);
                            self.order(Command::SaveWords(answers));
                        }
                        if ui.button("Revoir les mots").clicked() {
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
                    ui.label("Écrivez-les sur papier, dans l'ordre et avec leur numéro.");
                    ui.colored_label(WARN, "Ni photo, ni fichier, ni message.");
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
        egui::Modal::new(egui::Id::unique("retrouver")).show(ui.ctx(), |ui| {
            ui.set_width(600.0);
            ui.heading("Retrouver un portefeuille");
            ui.label("Tapez vos 24 mots dans l'ordre, séparés par des espaces.");
            let label = ui.label("Vos 24 mots");
            let edit = egui::TextEdit::multiline(&mut *self.phrase.0);
            let field = ui.add(edit.desired_width(580.0).desired_rows(4));
            forget_history(ui, field.labelled_by(label.id).id);
            let words = monnaie::words::read(&self.phrase.0);
            let count = self.phrase.0.split_whitespace().count();
            match &words {
                Ok(_) => ui.colored_label(GOOD, "Ces 24 mots sont valables."),
                Err(e) if count >= monnaie::words::COUNT => ui.colored_label(BAD, e),
                Err(_) => ui.label(format!("{count} sur {}", monnaie::words::COUNT)),
            };
            ui.label("Choisissez un mot de passe pour cet ordinateur.");
            let [new, again] = &mut self.new_password;
            password_field(ui, "Nouveau mot de passe", new);
            password_field(ui, "Le même, encore une fois", again);
            let min = monnaie::walletlock::MIN_PASSWORD;
            let short = new.0.chars().count() < min;
            let same = *new.0 == *again.0;
            if !new.0.is_empty() && short {
                ui.colored_label(BAD, format!("Au moins {min} caractères."));
            } else if !again.0.is_empty() && !same {
                ui.colored_label(BAD, "Les deux mots de passe sont différents.");
            }
            if let Some((false, e)) = &view.notice {
                ui.colored_label(BAD, e);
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
                if ui.button("Annuler").clicked() || view.wallet == WalletState::Ready {
                    self.show_restore = false;
                    self.phrase = Secret::default();
                    self.new_password = Default::default();
                }
            });
        });
    }

    fn overview(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.heading("Solde");
        if view.node.is_none() {
            ui.colored_label(
                WARN,
                "Le nœud ne répond pas : ces montants peuvent être anciens.",
            );
        }
        egui::Grid::new("solde")
            .num_columns(2)
            .spacing([40.0, 8.0])
            .show(ui, |ui| {
                ui.label("Disponible");
                ui.label(RichText::new(coins(view.available)).size(20.0).strong());
                ui.end_row();
                if view.returning > 0 {
                    ui.label("Monnaie de vos envois en attente");
                    ui.label(coins(view.returning));
                    ui.end_row();
                }
                ui.label("Minage en maturation");
                ui.label(coins(view.maturing));
                ui.end_row();
                ui.label("Total");
                ui.label(coins(view.available + view.returning + view.maturing));
                ui.end_row();
            });
        muted(
            ui,
            &format!(
                "Une récompense de minage se dépense après {} blocs.",
                monnaie::params::COINBASE_MATURITY
            ),
        );
        ui.add_space(10.0);
        ui.heading("Derniers mouvements");
        if view.sent.is_empty() && view.coins.is_empty() {
            muted(ui, "Rien pour l'instant.");
        }
        self.sent_rows(ui, &view.sent[..view.sent.len().min(3)], view.busy);
        coin_rows(ui, "apercu", &view.coins[..view.coins.len().min(8)]);
    }

    fn send(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.heading("Envoyer des BXL");
        ui.label(format!("Disponible : {}", coins(view.available)));
        ui.add_space(6.0);
        let field = |ui: &mut egui::Ui, name: &str, hint: &str, text: &mut String, width: f32| {
            let label = ui.label(name);
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .desired_width(width),
            )
            .labelled_by(label.id);
        };
        let hint = monnaie::params::chain().bech32_hrp;
        field(
            ui,
            "Adresse du destinataire",
            &format!("{hint}1q…"),
            &mut self.dest,
            560.0,
        );
        field(ui, "Montant en BXL", "1,5", &mut self.amount, 220.0);
        field(
            ui,
            "Frais en unités par vB (facultatif)",
            "automatiques",
            &mut self.fee_rate,
            220.0,
        );
        if !self.form_error.is_empty() {
            ui.colored_label(BAD, &self.form_error);
        }
        ui.add_space(6.0);
        let can = !view.busy && view.node.as_ref().is_some_and(|n| !n.syncing);
        if primary(ui, can, "Vérifier l'envoi").clicked() {
            match read_form(&self.dest, &self.amount, &self.fee_rate) {
                Ok(c) => {
                    self.form_error.clear();
                    self.order(c);
                }
                Err(e) => self.form_error = e,
            }
        }
        muted(
            ui,
            "Vous verrez les frais avant de confirmer. Rien ne part avant.",
        );
    }

    fn confirm_window(&mut self, ui: &mut egui::Ui, view: &View) {
        let Some(d) = &view.draft else {
            // Parti (ou peut-être parti) : le formulaire est vidé, pour ne pas payer deux fois.
            if !view.busy && std::mem::take(&mut self.confirmed) && !view.unsent {
                self.dest.clear();
                self.amount.clear();
                self.tab = Tab::History;
            }
            return;
        };
        if !view.busy {
            self.confirmed = false;
        }
        egui::Modal::new(egui::Id::unique("confirmer")).show(ui.ctx(), |ui| {
            ui.set_width(520.0);
            ui.heading("Confirmer l'envoi");
            ui.label(if d.own {
                "Destinataire : votre propre adresse, les pièces restent à vous"
            } else {
                "Destinataire"
            });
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
                        ui.label(name);
                        ui.label(RichText::new(coins(v)).strong());
                        ui.end_row();
                    }
                });
            ui.colored_label(
                WARN,
                "Un envoi ne peut pas être annulé. Vérifiez bien l'adresse.",
            );
            if view.has_password {
                password_field(ui, "Mot de passe", &mut self.password);
            }
            if !view.draft_error.is_empty() {
                ui.colored_label(BAD, &view.draft_error);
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
                    .add_enabled(!view.busy, egui::Button::new("Annuler"))
                    .clicked()
                {
                    self.password = Secret::default();
                    self.order(Command::Cancel);
                }
            });
        });
    }

    fn receive(&mut self, ui: &mut egui::Ui, view: &View) {
        ui.heading("Recevoir des BXL");
        let Some(address) = view.addresses.first() else {
            ui.label("Créez une adresse, puis donnez-la à la personne qui vous paie.");
            if primary(ui, !view.busy, "Créer une adresse").clicked() {
                self.order(Command::NewAddress(Secret::default()));
            }
            return;
        };
        ui.horizontal(|ui| {
            let qr = self.qr(ui.ctx(), address);
            ui.image((qr, egui::vec2(190.0, 190.0)));
            ui.vertical(|ui| {
                ui.label("Votre adresse la plus récente");
                ui.monospace(address);
                ui.horizontal(|ui| {
                    if primary(ui, true, "Copier l'adresse").clicked() {
                        ui.ctx().copy_text(address.clone());
                    }
                    if ui
                        .add_enabled(!view.busy, egui::Button::new("Nouvelle adresse"))
                        .clicked()
                    {
                        let password = std::mem::take(&mut self.password);
                        self.order(Command::NewAddress(password));
                    }
                });
                if view.has_password && view.pool_empty {
                    ui.label("Plus d'adresse d'avance : la suivante demande le mot de passe.");
                    password_field(ui, "Mot de passe", &mut self.password);
                }
                muted(
                    ui,
                    "Pour rester discret, une adresse par paiement est préférable.",
                );
                muted(
                    ui,
                    if view.has_words && !view.words_cover_all {
                        "Les anciennes marchent toujours, mais vos 24 mots ne les couvrent pas."
                    } else {
                        "Les anciennes adresses marchent toujours."
                    },
                );
            });
        });
        ui.add_space(10.0);
        ui.collapsing(
            format!("Toutes les adresses ({})", view.addresses.len()),
            |ui| {
                muted(
                    ui,
                    "Celles de la monnaie rendue par vos envois y sont aussi.",
                );
                for (i, a) in view.addresses.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.monospace(a);
                        if view.has_words && i >= view.covered_addresses {
                            ui.colored_label(WARN, "hors des 24 mots");
                        }
                        if ui.small_button("Copier").clicked() {
                            ui.ctx().copy_text(a.clone());
                        }
                    });
                }
            },
        );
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
        ui.heading("Envois faits d'ici");
        if view.sent.is_empty() {
            muted(ui, "Aucun envoi.");
        }
        self.sent_rows(ui, &view.sent, view.busy);
        ui.add_space(10.0);
        ui.heading(format!("Pièces du portefeuille ({})", view.coins.len()));
        muted(ui, "Les pièces déjà dépensées n'apparaissent pas ici.");
        coin_rows(ui, "pieces", &view.coins[..view.coins.len().min(MAX_ROWS)]);
        if view.coins.len() > MAX_ROWS {
            muted(
                ui,
                &format!("Seules les {MAX_ROWS} plus récentes sont affichées."),
            );
        }
    }

    fn sent_rows(&self, ui: &mut egui::Ui, sent: &[Sent], busy: bool) {
        for s in sent {
            ui.horizontal_wrapped(|ui| {
                let (color, text) = match s.state {
                    SendState::Waiting => (WARN, "En attente"),
                    SendState::Confirmed => (GOOD, "Confirmé"),
                    SendState::Likely => (WARN, "À vérifier"),
                };
                let label = ui.colored_label(color, text);
                if s.state == SendState::Likely {
                    label.on_hover_text(
                        "Ses pièces sont dépensées, sans doute par cet envoi, mais rien ne le \
                         prouve d'ici. Demandez au destinataire avant de le refaire.",
                    );
                }
                ui.label(RichText::new(format!("−{}", coins(s.amount))).strong());
                ui.label("vers");
                ui.monospace(short(&s.dest)).on_hover_text(&s.dest);
                muted(ui, &format!("{}, frais {}", ago(s.time), coins(s.fee)));
                if ui.small_button("Copier l'identifiant").clicked() {
                    ui.ctx().copy_text(s.txid.clone());
                }
                if s.state == SendState::Waiting
                    && ui
                        .add_enabled(!busy, egui::Button::new("Renvoyer").small())
                        .on_hover_text("Le donner de nouveau au nœud, s'il tarde à être confirmé")
                        .clicked()
                {
                    self.order(Command::Resend(s.txid.clone()));
                }
            });
        }
    }

    fn backup_window(&mut self, ui: &mut egui::Ui, view: &View) {
        if !self.show_backup {
            return;
        }
        egui::Modal::new(egui::Id::unique("sauvegarde")).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading("Sauvegarder le portefeuille");
            ui.label("Copiez-le sur une clé USB, gardée ailleurs que près de l'ordinateur.");
            muted(ui, "Sur le même disque que le portefeuille, une panne détruirait les deux.");
            if view.has_password {
                ui.label("Le même mot de passe la protège : sans lui, elle ne sert à rien.");
            } else {
                ui.colored_label(
                    WARN,
                    "Ce fichier n'est pas protégé par un mot de passe : qui l'a peut prendre vos pièces.",
                );
            }
            let label = ui.label("Fichier à créer");
            ui.add(egui::TextEdit::singleline(&mut self.backup_path).desired_width(540.0))
                .labelled_by(label.id);
            ui.horizontal(|ui| {
                let can = !view.busy && self.backup_path.trim().starts_with('/');
                if primary(ui, can, "Enregistrer la copie").clicked() {
                    self.order(Command::Backup(self.backup_path.trim().into()));
                    self.show_backup = false;
                }
                if ui.button("Annuler").clicked() {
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
    let label = ui.label(name);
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

fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(Color32::BLACK)).fill(ACCENT);
    ui.add_enabled(enabled, b)
}

/// Éteint pendant un travail : on ne saurait pas s'il est fait ou annulé.
fn cancel(ui: &mut egui::Ui, view: &View) -> bool {
    ui.add_enabled(!view.busy, egui::Button::new("Annuler"))
        .clicked()
}

fn muted(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().color(MUTED));
}

fn coin_rows(ui: &mut egui::Ui, id: &str, rows: &[CoinRow]) {
    egui::Grid::new(id)
        .num_columns(4)
        .striped(true)
        .spacing([24.0, 6.0])
        .show(ui, |ui| {
            for c in rows {
                ui.label(if c.coinbase { "Minage" } else { "Reçu" });
                ui.label(RichText::new(format!("+{}", coins(c.value))).strong());
                let count = match c.confirmations {
                    n @ (0 | 1) => format!("{n} confirmation"),
                    n => format!("{n} confirmations"),
                };
                if c.spendable {
                    ui.colored_label(MUTED, count);
                } else {
                    ui.colored_label(WARN, format!("{count}, en maturation"));
                }
                ui.monospace(short(&c.address))
                    .on_hover_text(format!("{}\ntransaction {}", c.address, c.txid));
                ui.end_row();
            }
        });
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
            let mut h = Harness::builder().build_ui_state(|ui, app: &mut App| app.draw(ui), app);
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
        h.get_by_label("Créer une adresse").click();
        wait(&mut h, "adresse", &|v| v.addresses.len() == 1);
        let mine = view.lock().unwrap().addresses[0].clone();
        for (n, to) in [(1, &mine), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }
        wait(&mut h, "solde", &|v| v.available > 0);

        h.get_by_label("Envoyer").click();
        h.step();
        h.step();
        h.state_mut().dest = elsewhere.clone();
        h.state_mut().amount = "2,5".into();
        h.step();
        h.get_by_label("Vérifier l'envoi").click();
        wait(&mut h, "confirmation", &|v| v.draft.is_some());
        assert!(view.lock().unwrap().sent.is_empty());
        h.get_by_label("Annuler").click();
        wait(&mut h, "annulation", &|v| v.draft.is_none());

        // Mot de passe, puis envoi : une faute de frappe d'abord.
        let secret = |s: &str| Secret(monnaie::walletlock::Password::new(s.into()));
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
        h.get_by_label("Vérifier l'envoi").click();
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
        h.get_by_label("En attente");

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
        for (n, to) in [(1, &covered), (100, &elsewhere)] {
            client(&addr).call("generate", json!([n, to])).unwrap();
        }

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
        wait(&mut h, "retrouvé", &|v| v.available > 0);
        h.step();
        assert!(!h.state().show_restore && h.state().phrase.0.is_empty());
        let v = view.lock().unwrap().clone();
        assert_eq!((v.addresses[0].clone(), v.uncovered), (covered, Some(0)));
        let _ = std::fs::remove_dir_all(&dir2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
