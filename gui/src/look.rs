//! L'apparence : couleurs, police, icônes et tableaux, sur le modèle de Bitcoin Core.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, Vec2};
use monnaie::lang::{english, tr};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        fn png(name: &str) -> &'static [u8] {
            match name {
                $($name => include_bytes!(concat!("../assets/core/", $name, ".png")),)*
                "logo" => crate::app::LOGO,
                _ => unreachable!("icône {name}"),
            }
        }
    };
}
icons!(
    "overview",
    "send",
    "receive",
    "history",
    "synced",
    "connect0",
    "connect1",
    "connect2",
    "connect3",
    "connect4",
    "lock_closed",
    "lock_open",
    "hd_enabled",
    "hd_disabled",
    "warning",
    "transaction0",
    "transaction2",
    "clock1",
    "clock2",
    "clock3",
    "clock4",
    "clock5",
    "tx_mined",
    "tx_input",
    "tx_output",
    "tx_inout",
    "editcopy",
    "editpaste",
    "remove",
    "add",
    "eye",
);

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn bold_family() -> FontFamily {
    FontFamily::Name("gras".into())
}

pub fn set_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, data, family) in [
        (
            "noto",
            &include_bytes!("../assets/police/NotoSans-Regular.ttf")[..],
            FontFamily::Proportional,
        ),
        (
            "noto-gras",
            &include_bytes!("../assets/police/NotoSans-Bold.ttf")[..],
            bold_family(),
        ),
    ] {
        let data = egui::FontData::from_static(data);
        fonts.font_data.insert(name.into(), data.into());
        let list = fonts.families.entry(family).or_default();
        list.insert(0, name.into());
    }
    ctx.set_fonts(fonts);

    // Comme les autres programmes : clair ou sombre selon le réglage de l'ordinateur.
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let dark = theme == egui::Theme::Dark;
        let pick = |light: u32, night: u32| rgb(if dark { night } else { light });
        let mut v = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let (window, base) = (pick(0xefefef, 0x2f3236), pick(0xffffff, 0x232629));
        let (button, border) = (pick(0xfafafa, 0x3b3f44), pick(0xb6b6b6, 0x5b6066));
        let text = pick(0x000000, 0xf4f5f7);
        let blue = pick(0x308cc6, 0x2a82da);
        (v.panel_fill, v.window_fill) = (window, window);
        (v.extreme_bg_color, v.faint_bg_color) = (base, pick(0xf7f7f7, 0x2a2d31));
        v.override_text_color = Some(text);
        v.selection.bg_fill = if dark { blue } else { rgb(0x9fd0ee) };
        v.selection.stroke = Stroke::new(1.0, text);
        v.window_stroke = Stroke::new(1.0, border);
        (v.window_corner_radius, v.menu_corner_radius) =
            (CornerRadius::same(4), CornerRadius::same(3));
        for (w, fill, stroke) in [
            (&mut v.widgets.noninteractive, window, border),
            (&mut v.widgets.inactive, button, border),
            (&mut v.widgets.hovered, pick(0xffffff, 0x464b51), blue),
            (&mut v.widgets.active, pick(0xd4d4d4, 0x24272a), blue),
            (&mut v.widgets.open, pick(0xdcdcdc, 0x3b3f44), border),
        ] {
            (w.bg_fill, w.weak_bg_fill) = (fill, fill);
            w.bg_stroke = Stroke::new(1.0, stroke);
            w.fg_stroke = Stroke::new(1.0, text);
            w.corner_radius = CornerRadius::same(3);
            w.expansion = 0.0;
        }
        ctx.set_visuals_of(theme, v);
    }
    ctx.all_styles_mut(|s| {
        for (kind, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Heading, 16.0),
            (egui::TextStyle::Monospace, 13.5),
            (egui::TextStyle::Small, 12.5),
        ] {
            if let Some(f) = s.text_styles.get_mut(&kind) {
                f.size = size;
            }
        }
        s.text_styles
            .insert(egui::TextStyle::Heading, FontId::new(16.0, bold_family()));
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.window_margin = egui::Margin::same(14);
        s.spacing.menu_margin = egui::Margin::same(4);
    });
}

pub fn good(ui: &egui::Ui) -> Color32 {
    rgb(if ui.visuals().dark_mode {
        0x5fc98a
    } else {
        0x1a7f37
    })
}

pub fn warn(ui: &egui::Ui) -> Color32 {
    rgb(if ui.visuals().dark_mode {
        0xf0b44c
    } else {
        0x8a5200
    })
}

/// Rouge des erreurs et des montants envoyés.
pub fn bad(ui: &egui::Ui) -> Color32 {
    rgb(if ui.visuals().dark_mode {
        0xff8080
    } else {
        0xc40000
    })
}

pub fn gray(ui: &egui::Ui) -> Color32 {
    rgb(if ui.visuals().dark_mode {
        0xa9afb8
    } else {
        0x626262
    })
}

pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold_family())
}

pub fn muted(ui: &mut egui::Ui, text: &str) {
    let text = tr(text);
    ui.label(RichText::new(text).small().color(gray(ui)));
}

fn texture(ctx: &egui::Context, name: &'static str) -> egui::TextureHandle {
    let id = egui::Id::unique(("icone", name));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let png = eframe::icon_data::from_png_bytes(png(name)).expect("icône intégrée");
    let mut rgba = png.rgba;
    if name != "logo" {
        // Blanche, elle prend ensuite la couleur du texte.
        rgba.chunks_exact_mut(4).for_each(|p| p[..3].fill(255));
    }
    let size = [png.width as usize, png.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
    let options = egui::TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    let t = ctx.load_texture(name, image, options);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

pub fn icon(ui: &egui::Ui, name: &'static str, size: f32) -> egui::Image<'static> {
    let t = texture(ui.ctx(), name);
    let image = egui::Image::new((t.id(), Vec2::splat(size)));
    match name {
        "logo" => image,
        _ => image.tint(ui.visuals().text_color()),
    }
}

pub fn paint_icon(ui: &egui::Ui, name: &'static str, rect: egui::Rect, color: Color32) {
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter()
        .image(texture(ui.ctx(), name).id(), rect, uv, color);
}

pub fn icon_button(ui: &mut egui::Ui, name: &'static str, help: &str) -> egui::Response {
    let help = tr(help);
    let b = ui.add(egui::Button::image(icon(ui, name, 16.0)));
    b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &help));
    b.on_hover_text(help)
}

/// Petite fenêtre qui attend une réponse.
pub fn modal(ui: &egui::Ui, id: egui::Id) -> egui::Modal {
    let frame = egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(18));
    egui::Modal::new(id).frame(frame)
}

/// Cadre simple autour d'une partie de la fenêtre.
pub fn panel<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .stroke(ui.visuals().window_stroke)
        .corner_radius(3)
        .inner_margin(egui::Margin::same(12))
        .show(ui, add)
        .inner
}

/// Une case de tableau : texte, couleur, alignée à droite ou non.
pub struct Cell(pub String, pub Color32, pub bool);

pub const ROW: f32 = 26.0;

/// Ligne de titres d'un tableau.
pub fn header(ui: &mut egui::Ui, widths: &[f32], titles: &[(&str, bool)]) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(widths.iter().sum(), ROW), egui::Sense::hover());
    let w = ui.visuals().widgets.inactive;
    ui.painter()
        .rect(rect, 0.0, w.bg_fill, w.bg_stroke, egui::StrokeKind::Inside);
    let color = ui.visuals().text_color();
    let cells: Vec<_> = titles
        .iter()
        .map(|(t, right)| Cell(tr(t), color, *right))
        .collect();
    cells_in(ui, rect, widths, &cells);
}

/// Ligne d'un tableau ; `icon` occupe la première colonne si elle est vide.
pub fn row(
    ui: &mut egui::Ui,
    index: usize,
    selected: bool,
    icon: Option<(&'static str, Color32)>,
    widths: &[f32],
    cells: &[Cell],
) -> egui::Response {
    let size = egui::vec2(widths.iter().sum(), ROW);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let v = ui.visuals();
    let fill = match (selected, index % 2) {
        (true, _) => v.selection.bg_fill,
        (_, 0) => v.extreme_bg_color,
        _ => v.faint_bg_color,
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    if let Some((name, color)) = icon {
        let center = egui::pos2(rect.left() + widths[0] / 2.0, rect.center().y);
        paint_icon(
            ui,
            name,
            egui::Rect::from_center_size(center, Vec2::splat(16.0)),
            color,
        );
    }
    cells_in(ui, rect, widths, cells);
    let text: Vec<&str> = cells
        .iter()
        .map(|c| c.0.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    let text = text.join(" ");
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Row, true, selected, &text));
    response
}

fn cells_in(ui: &egui::Ui, rect: egui::Rect, widths: &[f32], cells: &[Cell]) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut x = rect.left();
    for (Cell(text, color, right), width) in cells.iter().zip(widths) {
        let cell = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(*width, ROW));
        let inner = cell.shrink2(egui::vec2(8.0, 0.0));
        let (pos, align) = match right {
            true => (inner.right_center(), egui::Align2::RIGHT_CENTER),
            false => (inner.left_center(), egui::Align2::LEFT_CENTER),
        };
        let painter = ui.painter().with_clip_rect(cell.intersect(ui.clip_rect()));
        painter.text(pos, align, text, font.clone(), *color);
        x += width;
    }
}

fn local(time: u64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(i64::try_from(time).ok()?, 0)
        .single()
}

pub fn date(time: u64) -> String {
    local(time).map_or(String::new(), |t| {
        let format = match english() {
            true => "%Y-%m-%d %H:%M",
            false => "%d/%m/%Y %H:%M",
        };
        t.format(format).to_string()
    })
}

/// Les deux heures tombent-elles le même jour (`%F`), le même mois (`%Y-%m`)… de l'ordinateur ?
pub fn same(format: &str, a: u64, b: u64) -> bool {
    match (local(a), local(b)) {
        (Some(a), Some(b)) => a.format(format).to_string() == b.format(format).to_string(),
        _ => false,
    }
}
