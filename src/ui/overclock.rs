//! Carte « Fréquence d'interrogation (overclock USB) » de l'onglet Manette.
//! Ne fait que lire l'état du thread d'overclock et lui poster des commandes.

use eframe::egui::{self, RichText};

use crate::config::OverclockSettings;
use crate::hid::protocol::{ConnectionType, ControllerKind};
use crate::hid::worker::ControllerSnapshot;
use crate::overclock::{
    max_rate_hz, sanitize_target, target_label, NodeReport, OverclockHandle, ProbeReport, ServiceState, UsbSpeed,
    MSG_ABOVE_1000, MSG_BLUETOOTH, MSG_MEMORY_INTEGRITY, MSG_SERVICE_MISSING, TARGETS,
};
use crate::theme::{self, GREEN, MUTED, ORANGE, PRIMARY, RED};

pub fn card(ui: &mut egui::Ui, oc: &OverclockHandle, snap: Option<&ControllerSnapshot>, settings: &mut OverclockSettings) {
    let view = oc.view();
    settings.target_hz = sanitize_target(settings.target_hz);
    let report = view.report.as_ref();
    let node = report.and_then(|r| r.node.as_ref());
    let conn = snap.map(|s| s.device.connection);
    let busy = view.busy.is_some();
    // Plafond du port : 8000 Hz en High-Speed, 1000 Hz en Full-Speed (inconnu tant que la sonde n'a pas abouti).
    let max_hz = node.and_then(|n| n.speed).map(max_rate_hz);

    egui::Grid::new("oc_grid").num_columns(2).spacing([12.0_f32, 4.0_f32]).show(ui, |ui| {
        theme::kv(ui, "Fréquence mesurée", measured_text(snap));
        if let Some(s) = snap.filter(|s| s.fresh_hz > 0.0_f32) {
            theme::kv(ui, "Données nouvelles", format!("{:.0} Hz (horodatage IMU)", s.fresh_hz));
        }
        ui.label(RichText::new("Fréquence demandée").color(PRIMARY).strong());
        egui::ComboBox::new("oc_target", "").selected_text(target_label(settings.target_hz)).show_ui(ui, |ui| {
            for t in TARGETS {
                let reachable = t == 0 || max_hz.is_none_or(|m| t <= m);
                ui.add_enabled_ui(reachable, |ui| ui.selectable_value(&mut settings.target_hz, t, target_label(t)));
            }
        });
        ui.end_row();
        theme::kv(ui, "Maximum possible", max_text(node));
        theme::kv(ui, "Fréquence d'origine", origin_text(node));
        theme::kv(ui, "Réglage hidusbf", applied_text(node));
        theme::kv(ui, "Pilote hidusbf", driver_text(report));
        theme::kv(ui, "Service hidusbf", report.map_or_else(|| "analyse en cours…".to_owned(), |r| r.service.label_fr()));
        theme::kv(ui, "Intégrité de la mémoire", hvci_text(report));
    });

    let target = settings.target_hz;
    let mut can_apply = !busy && target > 0;
    match conn {
        None => {
            ui.label(RichText::new("Branchez la manette en USB pour régler sa fréquence d'interrogation.").color(MUTED).small());
            can_apply = false;
        }
        Some(ConnectionType::Bluetooth) => {
            theme::warning_banner(ui, MSG_BLUETOOTH);
            can_apply = false;
        }
        Some(ConnectionType::Usb) => {}
    }
    if let Some(r) = report {
        if r.service == ServiceState::Missing {
            theme::warning_banner(ui, MSG_SERVICE_MISSING);
            can_apply = false;
        }
        if r.memory_integrity == Some(true) && r.driver.as_ref().is_some_and(|d| d.is_patching()) {
            theme::warning_banner(ui, MSG_MEMORY_INTEGRITY);
            can_apply = false;
        }
        if conn == Some(ConnectionType::Usb) && r.node.is_none() && !busy {
            theme::warning_banner(ui, "Nœud USB de la manette introuvable : rebranchez-la puis cliquez sur Actualiser.");
            can_apply = false;
        }
    }
    if let Some(n) = node {
        if let Some(p) = n.problem {
            ui.label(
                RichText::new(format!(
                    "Windows signale un problème sur la manette (code {p}). Si un réglage hidusbf est présent, \
                     utilisez « Revenir à la valeur d'origine »."
                ))
                .color(RED),
            );
        }
        if let Some(e) = &n.usb_error {
            ui.label(RichText::new(format!("Descripteur USB illisible : {e}.")).color(MUTED).small());
        }
        let origin = n.original_hz();
        let not_above_origin = target > 0 && origin.is_some_and(|o| target as f32 <= o + 0.5_f32);
        if n.kind == ControllerKind::DualSenseEdge && origin.is_some_and(|o| o >= 999.0_f32) && target <= 1000 {
            ui.label(
                RichText::new(
                    "La DualSense Edge interroge déjà à 1000 Hz d'origine : seules les fréquences de 2000 à 8000 Hz \
                     changent quelque chose.",
                )
                .color(MUTED)
                .small(),
            );
        } else if not_above_origin {
            ui.label(RichText::new("La fréquence demandée ne dépasse pas celle d'origine.").color(MUTED).small());
        }
        if let Some(m) = max_hz.filter(|&m| target > m) {
            ui.label(
                RichText::new(format!("{target} Hz dépasse le maximum de ce port USB ({m} Hz).")).color(ORANGE).small(),
            );
            can_apply = false;
        }
        if not_above_origin {
            can_apply = false;
        }
        if can_apply && n.configured_target() != target {
            theme::warning_banner(
                ui,
                &format!(
                    "La fréquence demandée ({target} Hz) n'est pas appliquée à cette manette. Le réglage hidusbf suit \
                     le port USB : réappliquez-le après un changement de port."
                ),
            );
        }
        if target > 1000 {
            ui.label(RichText::new(MSG_ABOVE_1000).color(MUTED).small());
        }
        if target == 0 && n.has_hidusbf_config() && !busy {
            ui.label(
                RichText::new("Un réglage hidusbf est encore présent : « Revenir à la valeur d'origine » le retire.")
                    .color(ORANGE)
                    .small(),
            );
        }
    }

    ui.add_space(4.0_f32);
    ui.horizontal_wrapped(|ui| {
        let label = if target > 0 { format!("Appliquer {target} Hz") } else { "Appliquer".to_owned() };
        let apply = ui.add_enabled(can_apply, egui::Button::new(label)).on_hover_text(
            "Pose le filtre hidusbf sur la manette puis la redémarre. Une fenêtre UAC demande les droits administrateur.",
        );
        if apply.clicked() {
            oc.apply(target);
        }
        let revert = ui
            .add_enabled(!busy && node.is_some(), egui::Button::new("Revenir à la valeur d'origine"))
            .on_hover_text("Retire le filtre hidusbf de la manette et la redémarre (fenêtre UAC si un réglage est présent).");
        if revert.clicked() {
            settings.target_hz = 0;
            oc.revert();
        }
        if ui.add_enabled(!busy, egui::Button::new("↻ Actualiser")).clicked() {
            oc.refresh();
        }
    });
    if let Some(b) = &view.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(b).color(PRIMARY));
        });
    }
    if let Some((ok, msg)) = &view.last {
        ui.label(RichText::new(msg).color(if *ok { GREEN } else { ORANGE }));
    }

    if let (Some(n), Some(r)) = (node, report) {
        egui::CollapsingHeader::new("Détails techniques").show(ui, |ui| details(ui, n, r));
    }
    ui.label(
        RichText::new(
            "hidusbf (pilote tiers de SweetLow) réécrit l'intervalle d'interrogation USB des points de terminaison \
             d'interruption de la manette. Il n'agit qu'en USB ; chaque modification redémarre brièvement la manette.",
        )
        .color(MUTED)
        .small(),
    );
}

fn details(ui: &mut egui::Ui, n: &NodeReport, r: &ProbeReport) {
    egui::Grid::new("oc_details").num_columns(2).spacing([12.0_f32, 4.0_f32]).show(ui, |ui| {
        theme::kv(ui, "Nœud USB", n.instance_id.clone());
        let opened = match (n.effective_b_interval, n.effective_hz()) {
            (Some(b), Some(hz)) => format!("{hz:.0} Hz (bInterval {b})"),
            _ => "inconnu".to_owned(),
        };
        theme::kv(ui, "Canal ouvert", opened);
        let filters = if n.lower_filters.is_empty() { "(aucun)".to_owned() } else { n.lower_filters.join(", ") };
        theme::kv(ui, "LowerFilters", filters);
        let value = n.override_b_interval.map_or_else(|| "(absent)".to_owned(), |b| b.to_string());
        theme::kv(ui, "bInterval forcé", value);
        theme::kv(ui, "Droits", if r.elevated { "administrateur" } else { "standard (UAC requis)" });
    });
}

fn measured_text(snap: Option<&ControllerSnapshot>) -> String {
    match snap {
        None => "— (aucune manette)".to_owned(),
        Some(s) if s.report_hz <= 0.0_f32 => "mesure en cours…".to_owned(),
        Some(s) => format!("{:.0} Hz", s.report_hz),
    }
}

fn max_text(node: Option<&NodeReport>) -> String {
    match node.and_then(|n| n.speed) {
        Some(UsbSpeed::Low) => "non pris en charge (Low-Speed)".to_owned(),
        Some(speed) => format!("{} Hz (bInterval 1)", max_rate_hz(speed)),
        None => "—".to_owned(),
    }
}

fn origin_text(node: Option<&NodeReport>) -> String {
    let Some(n) = node else { return "— (manette non branchée en USB)".to_owned() };
    match (n.speed, n.original_b_interval, n.original_hz()) {
        (Some(speed), Some(b), Some(hz)) => format!("{hz:.0} Hz (bInterval {b}, {})", speed.label_fr()),
        (Some(speed), _, _) => format!("inconnue ({})", speed.label_fr()),
        _ => "inconnue".to_owned(),
    }
}

fn applied_text(node: Option<&NodeReport>) -> String {
    let Some(n) = node else { return "—".to_owned() };
    match (n.filter_installed(), n.override_b_interval, n.configured_hz()) {
        (true, Some(b), Some(hz)) => format!("{hz:.0} Hz (filtre posé, bInterval {b})"),
        (true, _, _) => "filtre posé, sans fréquence".to_owned(),
        (false, Some(b), _) => format!("inactif (bInterval {b} sans filtre)"),
        (false, None, _) => "aucun (fréquence d'origine)".to_owned(),
    }
}

fn driver_text(report: Option<&ProbeReport>) -> String {
    let Some(r) = report else { return "analyse en cours…".to_owned() };
    match (&r.service, &r.driver) {
        (ServiceState::Missing, _) => "non installé".to_owned(),
        (_, Some(d)) => format!("v{} ({})", d.version, d.variant_fr()),
        (_, None) => "fichier hidusbf.sys introuvable".to_owned(),
    }
}

fn hvci_text(report: Option<&ProbeReport>) -> String {
    match report.map(|r| r.memory_integrity) {
        None => "analyse en cours…",
        Some(Some(true)) => "activée",
        Some(Some(false)) => "désactivée",
        Some(None) => "inconnue",
    }
    .to_owned()
}
