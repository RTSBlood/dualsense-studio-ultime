//! Thème sombre inspiré de daidr/dualsense-tester (fond noir, cartes bordées,
//! couleur primaire #2f81f7, accents #f14c4c / #f9aa53).

use eframe::egui::{self, Color32, Margin, RichText, Stroke};

pub const BG: Color32 = Color32::from_rgb(0, 0, 0);
pub const CARD: Color32 = Color32::from_rgb(12, 12, 14);
pub const CARD_BORDER: Color32 = Color32::from_rgb(38, 38, 44);
pub const FIELD: Color32 = Color32::from_rgb(24, 24, 28);
pub const TEXT: Color32 = Color32::from_rgb(235, 235, 240);
pub const MUTED: Color32 = Color32::from_rgb(140, 140, 150);
pub const PRIMARY: Color32 = Color32::from_rgb(0x2f, 0x81, 0xf7);
pub const RED: Color32 = Color32::from_rgb(0xf1, 0x4c, 0x4c);
pub const ORANGE: Color32 = Color32::from_rgb(0xf9, 0xaa, 0x53);
pub const GREEN: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);
pub const WARN_BG: Color32 = Color32::from_rgb(58, 40, 10);

pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = FIELD;
    v.faint_bg_color = Color32::from_rgb(18, 18, 22);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = PRIMARY;
    v.selection.bg_fill = PRIMARY.linear_multiply(0.55_f32);
    v.selection.stroke = Stroke::new(1.0_f32, PRIMARY);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    v.widgets.inactive.bg_fill = FIELD;
    v.widgets.inactive.weak_bg_fill = FIELD;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(34, 34, 40);
    v.widgets.active.weak_bg_fill = PRIMARY.linear_multiply(0.6_f32);
    v.slider_trailing_fill = true;
    style.visuals = v;
    style.spacing.item_spacing = egui::vec2(8.0_f32, 7.0_f32);
    style.spacing.button_padding = egui::vec2(10.0_f32, 4.0_f32);
    style.spacing.slider_width = 190.0_f32;
    style.spacing.interact_size.y = 22.0_f32;
    ctx.set_style(style);
}

/// Carte à bord arrondi avec titre optionnel.
pub fn card<R>(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::none()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
        .rounding(12.0_f32)
        .inner_margin(Margin::same(14.0_f32))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).strong().size(15.0_f32).color(TEXT));
                ui.add_space(4.0_f32);
            }
            add_contents(ui)
        })
        .inner
}

/// Pastille colorée (mode de connexion, état…).
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::none()
        .fill(color.linear_multiply(0.16_f32))
        .stroke(Stroke::new(1.0_f32, color.linear_multiply(0.7_f32)))
        .rounding(10.0_f32)
        .inner_margin(Margin::symmetric(8.0_f32, 2.0_f32))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).size(12.5_f32).strong());
        });
}

/// Bandeau d'avertissement non intrusif.
pub fn warning_banner(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none()
        .fill(WARN_BG)
        .stroke(Stroke::new(1.0_f32, ORANGE.linear_multiply(0.8_f32)))
        .rounding(8.0_f32)
        .inner_margin(Margin::symmetric(12.0_f32, 8.0_f32))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("⚠ {text}")).color(ORANGE));
        });
}

/// Ligne « libellé : valeur » dans une grille à deux colonnes.
pub fn kv(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    ui.label(RichText::new(label).color(PRIMARY).strong());
    ui.label(RichText::new(value.into()).monospace());
    ui.end_row();
}
