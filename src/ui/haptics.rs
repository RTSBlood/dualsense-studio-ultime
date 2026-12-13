//! Onglet « Haptique audio » : source, réglages DSP et vu-mètres en direct.

use std::sync::atomic::Ordering;

use eframe::egui::{self, RichText};

use super::graphs;
use crate::audio::engine::HapticShared;
use crate::config::{AudioSource, HapticMode, HapticSettings, HapticTarget};
use crate::theme::{self, GREEN, MUTED, ORANGE, PRIMARY, RED};

pub fn show(
    ui: &mut egui::Ui,
    settings: &mut HapticSettings,
    shared: &HapticShared,
    controller_connected: bool,
    player_playing: bool,
) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if settings.source == AudioSource::Loopback && shared.windows_muted.load(Ordering::Relaxed) {
            theme::warning_banner(
                ui,
                "Le son de Windows est coupé : la capture interne ne reçoit que du silence. \
                 Réactivez le son système pour que la manette vibre.",
            );
            ui.add_space(8.0_f32);
        }
        if !controller_connected {
            theme::warning_banner(ui, "Aucune manette connectée : les vibrations seront appliquées dès sa connexion.");
            ui.add_space(8.0_f32);
        }

        ui.columns(2, |cols| {
            theme::card(&mut cols[0], "Source audio", |ui| {
                ui.horizontal(|ui| {
                    let on = settings.enabled;
                    let label = if on { "● Moteur haptique activé" } else { "○ Moteur haptique désactivé" };
                    if ui
                        .add(egui::Button::new(RichText::new(label).strong().color(if on { GREEN } else { MUTED })))
                        .clicked()
                    {
                        settings.enabled = !settings.enabled;
                    }
                });
                ui.add_space(6.0_f32);
                ui.selectable_value(
                    &mut settings.source,
                    AudioSource::Loopback,
                    "Audio interne du PC (WASAPI Loopback)",
                );
                ui.selectable_value(
                    &mut settings.source,
                    AudioSource::Player,
                    "Audio du lecteur intégré (FFmpeg PCM)",
                );
                ui.add_space(6.0_f32);
                ui.checkbox(
                    &mut settings.controller_speaker,
                    "🎮 Faire aussi sortir ce son sur la manette (haut-parleur ou casque branché)",
                );
                if settings.controller_speaker {
                    ui.add(
                        egui::Slider::new(&mut settings.controller_speaker_volume, 0..=100)
                            .suffix(" %")
                            .text("Volume manette"),
                    );
                    let st = shared.speaker_status.lock().map(|s| s.clone()).unwrap_or_default();
                    if !st.is_empty() {
                        ui.label(RichText::new(st).color(MUTED).small());
                    }
                }
                ui.add_space(6.0_f32);
                match settings.source {
                    AudioSource::Loopback => {
                        let running = shared.loopback_running.load(Ordering::Relaxed);
                        ui.label(
                            RichText::new(shared.loopback_status())
                                .color(if running { MUTED } else { ORANGE })
                                .small(),
                        );
                        ui.label(
                            RichText::new(
                                "La capture est prélevée avant le volume maître de Windows : \
                                 modifier le volume système ne change pas l'intensité des vibrations.",
                            )
                            .color(MUTED)
                            .small(),
                        );
                    }
                    AudioSource::Player => {
                        ui.label(
                            RichText::new(if player_playing {
                                "Le lecteur intégré est en lecture."
                            } else {
                                "Le lecteur intégré est à l'arrêt : lancez un média dans l'onglet « Lecteur »."
                            })
                            .color(if player_playing { MUTED } else { ORANGE })
                            .small(),
                        );
                        ui.label(
                            RichText::new(
                                "Le PCM est prélevé avant le volume et la sourdine du lecteur : \
                                 les vibrations suivent la vidéo même haut-parleurs coupés.",
                            )
                            .color(MUTED)
                            .small(),
                        );
                    }
                }
                if settings.enabled && !shared.has_recent_audio() {
                    ui.label(RichText::new("Aucun signal audio reçu pour le moment.").color(MUTED).small());
                }
            });
            cols[0].add_space(10.0_f32);
            theme::card(&mut cols[0], "Intensité en direct", |ui| {
                let (l, r) = match settings.mode {
                    HapticMode::Hd => ("Actionneur gauche", "Actionneur droit"),
                    HapticMode::Rumble => ("Moteur gauche (basses)", "Moteur droit (aigus)"),
                };
                graphs::level_meter(ui, "Signal d'entrée", shared.meter_input.load(), PRIMARY);
                graphs::level_meter(ui, l, shared.meter_left.load(), RED);
                graphs::level_meter(ui, r, shared.meter_right.load(), ORANGE);
            });

            theme::card(&mut cols[1], "Mode de restitution", |ui| {
                ui.selectable_value(
                    &mut settings.mode,
                    HapticMode::Hd,
                    "Haptique HD : le son pilote directement les actionneurs (comme le projet d'origine)",
                );
                ui.selectable_value(
                    &mut settings.mode,
                    HapticMode::Rumble,
                    "Vibration classique : émulation de grondement (enveloppe par bandes)",
                );
                if settings.mode == HapticMode::Hd {
                    ui.add_space(6.0_f32);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Actionneurs").color(PRIMARY).strong());
                        for (v, label) in [
                            (HapticTarget::Both, "Les deux moteurs"),
                            (HapticTarget::Left, "Moteur gauche"),
                            (HapticTarget::Right, "Moteur droit"),
                        ] {
                            ui.selectable_value(&mut settings.target, v, label);
                        }
                    });
                    egui::Grid::new("hd_grid").num_columns(2).spacing([12.0_f32, 8.0_f32]).show(ui, |ui| {
                        ui.label("Intensité");
                        ui.add(egui::Slider::new(&mut settings.hd_gain, 0.0_f32..=10.0_f32).fixed_decimals(2));
                        ui.end_row();
                        ui.label("Bande passante");
                        ui.add(
                            egui::Slider::new(&mut settings.hd_bandwidth_hz, 200.0_f32..=1450.0_f32)
                                .suffix(" Hz")
                                .fixed_decimals(0),
                        );
                        ui.end_row();
                    });
                    let st = shared.hd_status.lock().map(|s| s.clone()).unwrap_or_default();
                    if !st.is_empty() {
                        ui.label(RichText::new(st).color(MUTED).small());
                    }
                    ui.label(
                        RichText::new(
                            "« Les deux moteurs » : voie gauche → poignée gauche, voie droite → poignée droite. \
                             « Moteur gauche » / « Moteur droit » : mixage mono vers une seule poignée.",
                        )
                        .color(MUTED)
                        .small(),
                    );
                }
            });
            cols[1].add_space(10.0_f32);

            if settings.mode == HapticMode::Rumble {
            theme::card(&mut cols[1], "Réglages de la vibration classique", |ui| {
                egui::Grid::new("haptic_grid").num_columns(2).spacing([12.0_f32, 8.0_f32]).show(ui, |ui| {
                    ui.label("Gain global");
                    ui.add(egui::Slider::new(&mut settings.global_gain, 0.0_f32..=8.0_f32).fixed_decimals(2));
                    ui.end_row();
                    ui.label("Gain moteur gauche (Basses)");
                    ui.add(egui::Slider::new(&mut settings.left_gain, 0.0_f32..=4.0_f32).fixed_decimals(2));
                    ui.end_row();
                    ui.label("Gain moteur droit (Aigus)");
                    ui.add(egui::Slider::new(&mut settings.right_gain, 0.0_f32..=4.0_f32).fixed_decimals(2));
                    ui.end_row();
                    ui.label("Fréquence de coupure");
                    ui.add(egui::Slider::new(&mut settings.crossover_hz, 60.0_f32..=250.0_f32).suffix(" Hz").fixed_decimals(0));
                    ui.end_row();
                    ui.label("Limite basse (moteur gauche)");
                    ui.add(egui::Slider::new(&mut settings.low_cut_hz, 10.0_f32..=60.0_f32).suffix(" Hz").fixed_decimals(0));
                    ui.end_row();
                    ui.label("Limite haute (moteur droit)");
                    ui.add(egui::Slider::new(&mut settings.high_cut_hz, 250.0_f32..=1000.0_f32).suffix(" Hz").fixed_decimals(0));
                    ui.end_row();
                    ui.label("Seuil du noise gate");
                    ui.add(egui::Slider::new(&mut settings.noise_gate_db, -90.0_f32..=-10.0_f32).suffix(" dBFS").fixed_decimals(0));
                    ui.end_row();
                });
                ui.add_space(6.0_f32);
                let s = settings.sanitized();
                ui.label(
                    RichText::new(format!(
                        "Bandes effectives : gauche {:.0}–{:.0} Hz · droite {:.0}–{:.0} Hz",
                        s.low_cut_hz, s.crossover_hz, s.crossover_hz, s.high_cut_hz
                    ))
                    .monospace()
                    .color(MUTED),
                );
                ui.label(
                    RichText::new(
                        "Séparation Linkwitz-Riley 24 dB/oct : les fréquences aiguës n'atteignent pas le moteur lourd.",
                    )
                    .color(MUTED)
                    .small(),
                );
                ui.add_space(6.0_f32);
                if ui.button("Rétablir les réglages par défaut").clicked() {
                    let keep = settings.clone();
                    *settings = HapticSettings::default();
                    settings.enabled = keep.enabled;
                    settings.source = keep.source;
                    settings.mode = keep.mode;
                    settings.target = keep.target;
                    settings.hd_gain = keep.hd_gain;
                    settings.hd_bandwidth_hz = keep.hd_bandwidth_hz;
                }
                ui.label(RichText::new("Réglages enregistrés automatiquement dans config.json.").color(MUTED).small());
            });
            }
        });
    });
}
