//! Onglet « Manette » : connexion, schéma interactif, visualiseurs et sorties.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

use super::graphs::{self, apply_deadzone, ThreeAxisGraph};
use super::schematic::Schematic;
use crate::audio::engine::{HapticShared, HapticTest, TestWaveform};
use crate::config::{HapticTarget, Settings};
use crate::hid::protocol::*;
use crate::hid::worker::{ControllerSnapshot, HidCommand, HidHandle};
use crate::overclock::OverclockHandle;
use crate::theme::{self, MUTED, ORANGE, PRIMARY, RED};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LightbarEffect {
    Static,
    Rainbow,
}

pub struct ControllerUi {
    schematic: Schematic,
    gyro_graph: ThreeAxisGraph,
    accel_graph: ThreeAxisGraph,
    lightbar: [u8; 3],
    lightbar_effect: LightbarEffect,
    rainbow_hue: f32,
    rainbow_last: Instant,
    player_leds: u8,
    brightness: u8,
    mic_led: u8,
    rumble_left: u8,
    rumble_right: u8,
    left_trigger: TriggerEffect,
    right_trigger: TriggerEffect,
    drift_peak: [f32; 2],
    rumble_hold: bool,
    rumble_preset: Option<(RumblePreset, Instant)>,
    sent_rumble: (u8, u8),
    hd_test: HapticTest,
    last_seq: Option<u64>,
}

impl ControllerUi {
    pub fn new() -> Self {
        Self {
            schematic: Schematic::new(),
            gyro_graph: ThreeAxisGraph::new(),
            accel_graph: ThreeAxisGraph::new(),
            lightbar: [0, 255, 0],
            lightbar_effect: LightbarEffect::Static,
            rainbow_hue: 0.0_f32,
            rainbow_last: Instant::now(),
            player_leds: PLAYER_LED_OFF,
            brightness: 0,
            mic_led: MIC_LED_OFF,
            rumble_left: 0,
            rumble_right: 0,
            left_trigger: TriggerEffect::default(),
            right_trigger: TriggerEffect::default(),
            drift_peak: [0.0_f32; 2],
            rumble_hold: false,
            rumble_preset: None,
            sent_rumble: (0, 0),
            hd_test: HapticTest::default(),
            last_seq: None,
        }
    }

    /// Travail indépendant de l'onglet visible (historique IMU, effet arc-en-ciel).
    pub fn tick(&mut self, hid: &HidHandle, snap: Option<&ControllerSnapshot>) {
        if let Some(s) = snap {
            if let Some(input) = &s.input {
                if self.last_seq != Some(s.reports_total) {
                    self.last_seq = Some(s.reports_total);
                    self.gyro_graph.push([input.gyro[0] as f32, input.gyro[1] as f32, input.gyro[2] as f32]);
                    self.accel_graph.push([input.accel[0] as f32, input.accel[1] as f32, input.accel[2] as f32]);
                }
            }
        }
        // Séquences de test de la vibration classique.
        if let Some((preset, start)) = self.rumble_preset {
            match preset.value(start.elapsed().as_secs_f32()) {
                Some(v) => {
                    self.rumble_left = v.0;
                    self.rumble_right = v.1;
                }
                None => {
                    self.rumble_preset = None;
                    self.rumble_left = 0;
                    self.rumble_right = 0;
                }
            }
        }
        if (self.rumble_left, self.rumble_right) != self.sent_rumble {
            self.sent_rumble = (self.rumble_left, self.rumble_right);
            hid.send(HidCommand::ManualRumble { left: self.rumble_left, right: self.rumble_right });
        }
        if self.lightbar_effect == LightbarEffect::Rainbow && self.rainbow_last.elapsed() >= Duration::from_millis(33) {
            self.rainbow_last = Instant::now();
            self.lightbar = hsv_to_rgb(self.rainbow_hue, 1.0_f32, 1.0_f32);
            self.rainbow_hue = (self.rainbow_hue + 2.0_f32) % 360.0_f32;
            hid.send(HidCommand::Lightbar(self.lightbar));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        hid: &HidHandle,
        snap: Option<&ControllerSnapshot>,
        settings: &mut Settings,
        haptic: &HapticShared,
        haptics_driving: bool,
        overclock: &OverclockHandle,
    ) {
        let input = snap.and_then(|s| s.input.as_ref());
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.columns(3, |cols| {
                // -------- colonne 1 : connexion, fréquence d'interrogation, sticks, gâchettes
                theme::card(&mut cols[0], "Connexion", |ui| self.connection_card(ui, hid, snap));
                cols[0].add_space(10.0_f32);
                theme::card(&mut cols[0], "Fréquence d'interrogation (overclock USB)", |ui| {
                    super::overclock::card(ui, overclock, snap, &mut settings.overclock)
                });
                cols[0].add_space(10.0_f32);
                theme::card(&mut cols[0], "Sticks analogiques", |ui| self.sticks_card(ui, input, settings));
                cols[0].add_space(10.0_f32);
                theme::card(&mut cols[0], "Gâchettes analogiques", |ui| {
                    let (l, r) = input.map_or((0, 0), |i| (i.trigger_l, i.trigger_r));
                    graphs::trigger_bar(ui, "L2", l);
                    graphs::trigger_bar(ui, "R2", r);
                });

                // -------- colonne 2 : schéma, pavé tactile, IMU
                theme::card(&mut cols[1], "", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Schéma de la manette").strong().size(15.0_f32));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.checkbox(&mut settings.show_values, "Afficher les valeurs");
                        });
                    });
                    self.schematic.show(ui, input, settings.show_values);
                    if input.is_none() {
                        ui.label(RichText::new("En attente des données de la manette…").color(MUTED));
                    }
                });
                cols[1].add_space(10.0_f32);
                theme::card(&mut cols[1], "Pavé tactile", |ui| Self::touch_card(ui, input));
                cols[1].add_space(10.0_f32);
                theme::card(&mut cols[1], "Gyroscope", |ui| {
                    let g = input.map_or([0i16; 3], |i| i.gyro);
                    graphs::axis_value_bar(ui, "Tangage", g[0], PRIMARY);
                    graphs::axis_value_bar(ui, "Lacet", g[1], RED);
                    graphs::axis_value_bar(ui, "Roulis", g[2], ORANGE);
                    if settings.show_values {
                        self.gyro_graph.show(ui, 150.0_f32, "gyro");
                    }
                });
                cols[1].add_space(10.0_f32);
                theme::card(&mut cols[1], "Accéléromètre", |ui| {
                    let a = input.map_or([0i16; 3], |i| i.accel);
                    graphs::axis_value_bar(ui, "X", a[0], PRIMARY);
                    graphs::axis_value_bar(ui, "Y", a[1], RED);
                    graphs::axis_value_bar(ui, "Z", a[2], ORANGE);
                    if settings.show_values {
                        self.accel_graph.show(ui, 150.0_f32, "accel");
                    }
                    ui.add_space(6.0_f32);
                    // Inclinaison déduite du vecteur gravité (indépendante de l'échelle du capteur).
                    let (ax, ay, az) = (a[0] as f32, a[1] as f32, a[2] as f32);
                    let pitch = az.atan2((ax * ax + ay * ay).sqrt().max(1.0_f32));
                    let roll = ax.atan2(ay.abs().max(1.0_f32));
                    ui.horizontal(|ui| {
                        graphs::orientation_cube(ui, 170.0_f32, pitch, roll);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Orientation visuelle").strong());
                            ui.label(
                                RichText::new("Estimée à partir de la gravité mesurée par l'accéléromètre.")
                                    .color(MUTED)
                                    .small(),
                            );
                            if ui.button("Effacer l'historique").clicked() {
                                self.gyro_graph.reset();
                                self.accel_graph.reset();
                            }
                        });
                    });
                });

                // -------- colonne 3 : sorties
                theme::card(&mut cols[2], "Sorties", |ui| self.outputs_card(ui, hid));
                cols[2].add_space(10.0_f32);
                theme::card(&mut cols[2], "Test des moteurs", |ui| self.motor_test_card(ui, haptic, haptics_driving));
            });
        });
    }

    fn connection_card(&self, ui: &mut egui::Ui, hid: &HidHandle, snap: Option<&ControllerSnapshot>) {
        let Some(s) = snap else {
            ui.label(RichText::new(hid.status()).color(MUTED));
            ui.label(
                RichText::new("Branchez une DualSense ou une DualSense Edge en USB, ou appairez-la en Bluetooth.")
                    .color(MUTED)
                    .small(),
            );
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&s.device.name).strong().size(16.0_f32));
            let (txt, col) = match s.device.connection {
                ConnectionType::Usb => ("USB", PRIMARY),
                ConnectionType::Bluetooth => ("Bluetooth", Color32::from_rgb(0x8a, 0x7c, 0xff)),
            };
            theme::badge(ui, txt, col);
            theme::badge(ui, &format!("{:.0} Hz", s.report_hz), theme::GREEN);
        });
        if s.bt_simple_mode {
            theme::warning_banner(ui, "Rapports Bluetooth simplifiés reçus : passage en mode complet en cours…");
        }
        egui::Grid::new("conn_grid").num_columns(2).spacing([12.0_f32, 4.0_f32]).show(ui, |ui| {
            theme::kv(ui, "Modèle", s.device.kind.label());
            if let Some(i) = &s.input {
                theme::kv(ui, "N° de séquence", i.sequence.to_string());
                theme::kv(ui, "État de charge", i.charge.label_fr());
                theme::kv(ui, "Niveau de batterie", i.battery_range_label());
                theme::kv(ui, "Microphone", if i.mic_connected { "Connecté" } else { "Non connecté" });
                theme::kv(ui, "Casque", if i.headphone_connected { "Connecté" } else { "Non connecté" });
                if let Some(p) = i.edge_active_profile {
                    theme::kv(ui, "Profil actif (brut)", format!("0x{p:02X}"));
                }
                if let Some(t) = i.edge_trigger_level {
                    theme::kv(ui, "Niveau gâchettes (brut)", format!("0x{t:02X}"));
                }
            }
            if let Some(fw) = &s.device.firmware {
                theme::kv(ui, "Compilation", format!("{} {}", fw.build_date, fw.build_time));
                theme::kv(ui, "Info matérielle", format!("0x{:08X}", fw.hw_info));
                theme::kv(ui, "Type de firmware", format!("0x{:04X}", fw.fw_type));
                theme::kv(ui, "Série logicielle", format!("0x{:04X}", fw.sw_series));
                theme::kv(ui, "Version de mise à jour", fw.format_update_version());
                theme::kv(ui, "Firmware principal", FirmwareInfo::format_three_part(fw.main_fw_version));
                theme::kv(ui, "Firmware SBL", FirmwareInfo::format_three_part(fw.sbl_fw_version));
                theme::kv(ui, "Firmware DSP", fw.format_dsp());
                theme::kv(ui, "Firmware DSP MCU", FirmwareInfo::format_three_part(fw.spider_dsp_fw_version));
            }
        });
    }

    fn sticks_card(&mut self, ui: &mut egui::Ui, input: Option<&InputState>, settings: &mut Settings) {
        let sticks = input.map_or([[0.0_f32; 2]; 2], |i| {
            [
                [normalize_stick(i.stick_lx), normalize_stick(i.stick_ly)],
                [normalize_stick(i.stick_rx), normalize_stick(i.stick_ry)],
            ]
        });
        let raw = input.map_or([[128u8; 2]; 2], |i| [[i.stick_lx, i.stick_ly], [i.stick_rx, i.stick_ry]]);
        ui.columns(2, |cols| {
            for (k, ui) in cols.iter_mut().enumerate() {
                let [x, y] = sticks[k];
                let dz = if k == 0 { &mut settings.deadzone_left } else { &mut settings.deadzone_right };
                let mag = (x * x + y * y).sqrt();
                if mag < *dz {
                    self.drift_peak[k] = self.drift_peak[k].max(mag);
                }
                let (fx, fy) = apply_deadzone(x, y, *dz);
                ui.label(RichText::new(if k == 0 { "Stick gauche (L3)" } else { "Stick droit (R3)" }).strong());
                let side = ui.available_width().min(170.0_f32);
                graphs::joystick_graph(ui, side, x, y, *dz, fx, fy);
                ui.label(RichText::new(format!("X {x:+.4}  ({})", raw[k][0])).monospace());
                ui.label(RichText::new(format!("Y {y:+.4}  ({})", raw[k][1])).monospace());
                ui.label(RichText::new(format!("Amplitude {mag:.4}")).monospace());
                ui.label(RichText::new(format!("Dérive max. au repos {:.4}", self.drift_peak[k])).monospace().color(
                    if self.drift_peak[k] > 0.1_f32 { ORANGE } else { MUTED },
                ));
                ui.add(egui::Slider::new(dz, 0.0_f32..=0.5_f32).text("Zone morte").fixed_decimals(2));
            }
        });
        if ui.button("Réinitialiser la mesure de dérive").clicked() {
            self.drift_peak = [0.0_f32; 2];
        }
    }

    fn touch_card(ui: &mut egui::Ui, input: Option<&InputState>) {
        egui::Grid::new("touch_grid").num_columns(4).spacing([14.0_f32, 4.0_f32]).show(ui, |ui| {
            ui.label(RichText::new("Contact").color(PRIMARY).strong());
            ui.label(RichText::new("ID").color(PRIMARY).strong());
            ui.label(RichText::new("X / 1920").color(PRIMARY).strong());
            ui.label(RichText::new("Y / 1080").color(PRIMARY).strong());
            ui.end_row();
            for k in 0..2 {
                let t = input.map(|i| i.touch[k]).unwrap_or_default();
                let active = input.is_some() && t.active();
                ui.label(if active { format!("Point {} ●", k + 1) } else { format!("Point {} ○", k + 1) });
                ui.label(RichText::new(format!("0x{:02X}", t.id)).monospace());
                ui.label(RichText::new(t.x.to_string()).monospace());
                ui.label(RichText::new(t.y.to_string()).monospace());
                ui.end_row();
            }
        });
        let click = input.is_some_and(|i| i.buttons.touchpad);
        ui.label(if click { RichText::new("Clic du pavé : enfoncé").color(PRIMARY) } else { RichText::new("Clic du pavé : relâché").color(MUTED) });
    }

    fn outputs_card(&mut self, ui: &mut egui::Ui, hid: &HidHandle) {
        ui.label(RichText::new("Voyant du micro").color(PRIMARY).strong());
        ui.horizontal(|ui| {
            for (v, label) in [(MIC_LED_OFF, "Éteint"), (MIC_LED_ON, "Allumé"), (MIC_LED_BLINK, "Clignotant")] {
                if ui.selectable_label(self.mic_led == v, label).clicked() && self.mic_led != v {
                    self.mic_led = v;
                    hid.send(HidCommand::MicLed(v));
                }
            }
        });
        ui.separator();

        ui.label(RichText::new("Barre lumineuse").color(PRIMARY).strong());
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.lightbar_effect == LightbarEffect::Static, |ui| {
                if ui.color_edit_button_srgb(&mut self.lightbar).changed() {
                    hid.send(HidCommand::Lightbar(self.lightbar));
                }
            });
            ui.label(RichText::new(format!("#{:02X}{:02X}{:02X}", self.lightbar[0], self.lightbar[1], self.lightbar[2])).monospace());
        });
        ui.horizontal(|ui| {
            ui.label("Effet :");
            if ui.selectable_label(self.lightbar_effect == LightbarEffect::Static, "Statique").clicked() {
                self.lightbar_effect = LightbarEffect::Static;
            }
            if ui.selectable_label(self.lightbar_effect == LightbarEffect::Rainbow, "Arc-en-ciel").clicked() {
                self.lightbar_effect = LightbarEffect::Rainbow;
            }
        });
        ui.separator();

        ui.label(RichText::new("Voyants joueur").color(PRIMARY).strong());
        ui.horizontal_wrapped(|ui| {
            let sets = [
                (PLAYER_LED_OFF, "Éteints"),
                (PLAYER_LED_1, "1"),
                (PLAYER_LED_2, "2"),
                (PLAYER_LED_3, "3"),
                (PLAYER_LED_4, "4"),
                (PLAYER_LED_ALL, "Tous"),
            ];
            for (v, label) in sets {
                if ui.selectable_label(self.player_leds == v, label).clicked() && self.player_leds != v {
                    self.player_leds = v;
                    hid.send(HidCommand::PlayerLeds(v));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Luminosité :");
            for (v, label) in [(0u8, "Élevée"), (1, "Moyenne"), (2, "Faible")] {
                if ui.selectable_label(self.brightness == v, label).clicked() && self.brightness != v {
                    self.brightness = v;
                    hid.send(HidCommand::PlayerBrightness(v));
                }
            }
        });
        ui.separator();

        let mut trig_changed = false;
        trig_changed |= Self::trigger_editor(ui, "Gâchette adaptative gauche (L2)", "trig_l", &mut self.left_trigger);
        ui.add_space(6.0_f32);
        trig_changed |= Self::trigger_editor(ui, "Gâchette adaptative droite (R2)", "trig_r", &mut self.right_trigger);
        if trig_changed {
            hid.send(HidCommand::Triggers { left: self.left_trigger, right: self.right_trigger });
        }
    }

    fn motor_test_card(&mut self, ui: &mut egui::Ui, haptic: &HapticShared, haptics_driving: bool) {
        if haptics_driving {
            ui.label(
                RichText::new("Pendant un test, le moteur haptique audio est mis en pause automatiquement.")
                    .color(MUTED)
                    .small(),
            );
        }

        // ---- Vibration classique (émulation de grondement)
        ui.label(RichText::new("Vibration classique (émulation)").color(PRIMARY).strong());
        let preset_running = self.rumble_preset.is_some();
        let l = ui.add_enabled(
            !preset_running,
            egui::Slider::new(&mut self.rumble_left, 0..=255).text("Gauche (lourd)"),
        );
        let r = ui.add_enabled(
            !preset_running,
            egui::Slider::new(&mut self.rumble_right, 0..=255).text("Droit (léger)"),
        );
        ui.checkbox(&mut self.rumble_hold, "Maintenir les valeurs (pas de retour à zéro au relâchement)");
        if !self.rumble_hold && !preset_running {
            // Curseurs auto-réinitialisés au relâchement (SelfResettingSlider).
            if !(l.dragged() || l.is_pointer_button_down_on()) {
                self.rumble_left = 0;
            }
            if !(r.dragged() || r.is_pointer_button_down_on()) {
                self.rumble_right = 0;
            }
        }
        ui.horizontal_wrapped(|ui| {
            for p in RumblePreset::ALL {
                if ui.button(p.label_fr()).clicked() {
                    self.rumble_preset = Some((p, Instant::now()));
                }
            }
        });
        if ui.button("■ Arrêter la vibration").clicked() {
            self.rumble_preset = None;
            self.rumble_left = 0;
            self.rumble_right = 0;
        }
        ui.separator();

        // ---- Actionneurs HD (signal PCM)
        ui.label(RichText::new("Actionneurs HD (signal de test)").color(PRIMARY).strong());
        let t = &mut self.hd_test;
        egui::ComboBox::new("hd_test_wave", "Forme d'onde")
            .selected_text(t.waveform.label_fr())
            .width(220.0_f32)
            .show_ui(ui, |ui| {
                for w in TestWaveform::ALL {
                    ui.selectable_value(&mut t.waveform, w, w.label_fr());
                }
            });
        if t.waveform.uses_frequency() {
            ui.add(
                egui::Slider::new(&mut t.frequency, 10.0_f32..=1000.0_f32)
                    .logarithmic(true)
                    .suffix(" Hz")
                    .fixed_decimals(0)
                    .text("Fréquence"),
            );
        }
        ui.add(egui::Slider::new(&mut t.amplitude, 0.0_f32..=1.0_f32).fixed_decimals(2).text("Amplitude"));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!t.alternate, |ui| {
                for (v, label) in [
                    (HapticTarget::Both, "Les deux moteurs"),
                    (HapticTarget::Left, "Moteur gauche"),
                    (HapticTarget::Right, "Moteur droit"),
                ] {
                    ui.selectable_value(&mut t.target, v, label);
                }
            });
        });
        ui.checkbox(&mut t.alternate, "Alterner gauche / droite (toutes les 500 ms)");
        ui.horizontal(|ui| {
            let label = if t.active { "■ Arrêter le signal" } else { "▶ Lancer le signal" };
            if ui.button(label).clicked() {
                t.active = !t.active;
            }
            if t.active {
                ui.label(RichText::new("Signal en cours").color(theme::GREEN));
            }
        });
        ui.label(
            RichText::new("Astuce : entre 100 et 300 Hz le signal se ressent le mieux ; au-delà de 400 Hz il devient surtout audible.")
                .color(MUTED)
                .small(),
        );
        haptic.set_test(*t);
    }

    fn trigger_editor(ui: &mut egui::Ui, title: &str, id: &str, e: &mut TriggerEffect) -> bool {
        let mut changed = false;
        ui.label(RichText::new(title).color(PRIMARY).strong());
        let mut mode = e.mode;
        egui::ComboBox::new(id, "Mode")
            .selected_text(mode.label_fr())
            .width(240.0_f32)
            .show_ui(ui, |ui| {
                for m in TriggerMode::ALL {
                    ui.selectable_value(&mut mode, m, m.label_fr());
                }
            });
        if mode != e.mode {
            *e = TriggerEffect::with_mode_defaults(mode, *e);
            changed = true;
        }
        if e.mode.uses_start() {
            changed |= ui.add(egui::Slider::new(&mut e.start, 0..=255).text("Position de départ")).changed();
        }
        if e.mode.uses_end() {
            changed |= ui.add(egui::Slider::new(&mut e.end, 0..=255).text("Position de fin")).changed();
        }
        if e.mode.uses_force() {
            changed |= ui.add(egui::Slider::new(&mut e.force, 0..=255).text("Force")).changed();
        }
        if e.mode.uses_frequency() {
            changed |= ui.add(egui::Slider::new(&mut e.frequency, 0..=15).text("Fréquence")).changed();
        }
        let b = e.to_bytes();
        ui.label(
            RichText::new(format!(
                "Octets envoyés : {}",
                b.iter().map(|v| format!("{v:02X}")).collect::<Vec<_>>().join(" ")
            ))
            .monospace()
            .small()
            .color(MUTED),
        );
        changed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RumblePreset {
    Pulse,
    Left,
    Right,
    Ramp,
    Alternate,
    Max,
}

impl RumblePreset {
    const ALL: [RumblePreset; 6] = [Self::Pulse, Self::Left, Self::Right, Self::Ramp, Self::Alternate, Self::Max];

    fn label_fr(self) -> &'static str {
        match self {
            Self::Pulse => "Impulsion 200 ms",
            Self::Left => "Gauche seul 1 s",
            Self::Right => "Droit seul 1 s",
            Self::Ramp => "Rampe 0 → 255 (2 s)",
            Self::Alternate => "Alternance G/D (2 s)",
            Self::Max => "Les deux à fond 1 s",
        }
    }

    /// Valeurs (gauche, droite) à l'instant `t` ; None quand la séquence est finie.
    fn value(self, t: f32) -> Option<(u8, u8)> {
        match self {
            Self::Pulse => (t < 0.2_f32).then_some((255, 255)),
            Self::Left => (t < 1.0_f32).then_some((255, 0)),
            Self::Right => (t < 1.0_f32).then_some((0, 255)),
            Self::Max => (t < 1.0_f32).then_some((255, 255)),
            Self::Ramp => (t < 2.0_f32).then(|| {
                let v = (t / 2.0_f32 * 255.0_f32) as u8;
                (v, v)
            }),
            Self::Alternate => (t < 2.0_f32).then(|| if (t / 0.25_f32) as u32 & 1 == 0 { (255, 0) } else { (0, 255) }),
        }
    }
}
