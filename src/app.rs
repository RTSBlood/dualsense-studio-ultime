//! Application egui : onglets, barre d'état, raccourcis, glisser-déposer,
//! boîtes de dialogue asynchrones et sauvegarde automatique des réglages.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, TryRecvError};
use eframe::egui::{self, Key, Modifiers, RichText};

use crate::audio::engine::HapticEngine;
use crate::config::{AudioSource, HapticSettings, Settings};
use crate::hid::protocol::ConnectionType;
use crate::hid::worker::HidHandle;
use crate::media::player::{extension_of, MediaPlayer, AUDIO_EXTENSIONS, SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS};
use crate::overclock::OverclockHandle;
use crate::theme::{self, GREEN, MUTED, ORANGE, PRIMARY};
use crate::ui::controller::ControllerUi;
use crate::ui::haptics;
use crate::ui::player::{DialogKind, PlayerAction, PlayerUi};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Controller,
    Haptics,
    Player,
}

pub struct StudioApp {
    tab: Tab,
    settings: Settings,
    saved: Settings,
    pushed_haptics: HapticSettings,
    pushed_player_speaker: Option<(bool, u8)>,
    last_save_check: Instant,
    save_error: Option<String>,
    dialog_rx: Option<Receiver<(DialogKind, Option<PathBuf>)>>,
    fullscreen: bool,
    controller_ui: ControllerUi,
    player_ui: PlayerUi,
    overclock: OverclockHandle,
    // Ordre de destruction : lecteur (processus FFmpeg) → moteur haptique → HID.
    player: MediaPlayer,
    haptic: HapticEngine,
    hid: HidHandle,
}

impl StudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let settings = Settings::load();
        let hid = HidHandle::spawn();
        let haptic = HapticEngine::spawn(settings.haptics.clone(), hid.shared.clone());
        let overclock = OverclockHandle::spawn(hid.shared.clone());
        let player = MediaPlayer::new(
            haptic.audio_tx.clone(),
            haptic.shared.clone(),
            settings.player_volume,
            settings.player_muted,
        );
        Self {
            tab: Tab::Controller,
            saved: settings.clone(),
            pushed_haptics: settings.haptics.clone(),
            pushed_player_speaker: None,
            settings,
            last_save_check: Instant::now(),
            save_error: None,
            dialog_rx: None,
            fullscreen: false,
            controller_ui: ControllerUi::new(),
            player_ui: PlayerUi::new(),
            overclock,
            player,
            haptic,
            hid,
        }
    }

    fn open_dialog(&mut self, kind: DialogKind) {
        if self.dialog_rx.is_some() {
            return;
        }
        let (tx, rx) = bounded(1);
        // rfd est bloquant : la boîte de dialogue vit dans son propre thread.
        std::thread::spawn(move || {
            let mut media: Vec<&str> = VIDEO_EXTENSIONS.to_vec();
            media.extend_from_slice(AUDIO_EXTENSIONS);
            let dialog = match kind {
                DialogKind::Media => rfd::FileDialog::new()
                    .set_title("Ouvrir un média")
                    .add_filter("Vidéos et audio", &media)
                    .add_filter("Tous les fichiers", &["*"]),
                DialogKind::ExternalAudio => rfd::FileDialog::new()
                    .set_title("Ajouter une piste audio externe")
                    .add_filter("Pistes audio", AUDIO_EXTENSIONS),
                DialogKind::ExternalSubtitles => rfd::FileDialog::new()
                    .set_title("Ajouter des sous-titres externes")
                    .add_filter("Sous-titres", SUBTITLE_EXTENSIONS),
            };
            let _ = tx.send((kind, dialog.pick_file()));
        });
        self.dialog_rx = Some(rx);
    }

    fn poll_dialog(&mut self) {
        let Some(rx) = &self.dialog_rx else { return };
        match rx.try_recv() {
            Ok((kind, path)) => {
                self.dialog_rx = None;
                if let Some(p) = path {
                    match kind {
                        DialogKind::Media => self.player.open(p),
                        DialogKind::ExternalAudio => self.player.add_external_audio(p),
                        DialogKind::ExternalSubtitles => self.player.add_external_subtitles(p),
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.dialog_rx = None,
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let mut files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if files.is_empty() {
            return;
        }
        if !self.player.tools.ready() {
            self.player.rescan();
        }
        self.tab = Tab::Player;
        // Vidéo d'abord, puis pistes audio, puis sous-titres.
        let rank = |p: &PathBuf| {
            let e = extension_of(p);
            if SUBTITLE_EXTENSIONS.contains(&e.as_str()) {
                2
            } else if AUDIO_EXTENSIONS.contains(&e.as_str()) {
                1
            } else {
                0
            }
        };
        files.sort_by_key(|p| rank(p));
        for f in files {
            self.player.open_by_extension(f);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.tab != Tab::Player || ctx.wants_keyboard_input() {
            return;
        }
        let (space, left, right, f, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Space),
                i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                i.consume_key(Modifiers::NONE, Key::ArrowRight),
                i.consume_key(Modifiers::NONE, Key::F),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if space {
            self.player.toggle();
        }
        if left {
            self.player.seek_relative(-5.0_f64);
        }
        if right {
            self.player.seek_relative(5.0_f64);
        }
        if f {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if esc && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn sync_settings(&mut self) {
        self.settings.player_volume = self.player.volume;
        self.settings.player_muted = self.player.muted;
        let spk = (self.settings.player_controller_speaker, self.settings.player_controller_speaker_volume);
        if Some(spk) != self.pushed_player_speaker {
            self.haptic.shared.set_player_speaker(spk.0, spk.1);
            self.pushed_player_speaker = Some(spk);
        }
        if self.settings.haptics != self.pushed_haptics {
            self.haptic.shared.update_settings(&self.settings.haptics);
            self.pushed_haptics = self.settings.haptics.clone();
        }
        if self.last_save_check.elapsed() >= Duration::from_secs(1) {
            self.last_save_check = Instant::now();
            if self.settings != self.saved {
                match self.settings.save() {
                    Ok(()) => {
                        self.saved = self.settings.clone();
                        self.save_error = None;
                    }
                    Err(e) => self.save_error = Some(e),
                }
            }
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context, snap: Option<&crate::hid::worker::ControllerSnapshot>) {
        egui::TopBottomPanel::top("barre_superieure")
            .frame(egui::Frame::none().fill(theme::BG).inner_margin(egui::Margin::symmetric(14.0_f32, 10.0_f32)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DualSense Studio Ultime").size(20.0_f32).strong().color(PRIMARY));
                    ui.add_space(18.0_f32);
                    for (tab, label) in [
                        (Tab::Controller, "🎮 Manette"),
                        (Tab::Haptics, "〰 Haptique audio"),
                        (Tab::Player, "🎬 Lecteur multimédia"),
                    ] {
                        if ui.selectable_label(self.tab == tab, RichText::new(label).size(15.0_f32)).clicked() {
                            self.tab = tab;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match snap {
                            Some(s) => {
                                if let Some(i) = &s.input {
                                    let charging = i.charge.is_charging();
                                    let txt = match i.battery_percent() {
                                        Some(p) => format!("{}Batterie {p} %", if charging { "⚡ " } else { "" }),
                                        None => "Batterie ?".to_owned(),
                                    };
                                    let col = match i.battery_percent() {
                                        Some(p) if p < 20 && !charging => theme::RED,
                                        _ => GREEN,
                                    };
                                    theme::badge(ui, &txt, col);
                                }
                                theme::badge(ui, &format!("{:.0} Hz", s.report_hz), MUTED);
                                let (txt, col) = match s.device.connection {
                                    ConnectionType::Usb => ("USB", PRIMARY),
                                    ConnectionType::Bluetooth => ("Bluetooth", egui::Color32::from_rgb(0x8a, 0x7c, 0xff)),
                                };
                                theme::badge(ui, txt, col);
                                ui.label(RichText::new(s.device.kind.label()).strong());
                            }
                            None => {
                                theme::badge(ui, "Aucune manette", MUTED);
                            }
                        }
                        if self.settings.haptics.enabled {
                            let muted = self.settings.haptics.source == AudioSource::Loopback
                                && self.haptic.shared.windows_muted.load(std::sync::atomic::Ordering::Relaxed);
                            if muted {
                                theme::badge(ui, "Son Windows coupé", ORANGE);
                            } else {
                                theme::badge(ui, "Haptique active", GREEN);
                            }
                        }
                        if let Some(e) = &self.save_error {
                            ui.label(RichText::new(format!("config.json : {e}")).color(ORANGE).small());
                        }
                    });
                });
            });
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.hid.snapshot();
        self.controller_ui.tick(&self.hid, snap.as_ref());
        self.overclock.observe(snap.as_ref());
        self.poll_dialog();
        self.handle_dropped_files(ctx);
        self.handle_shortcuts(ctx);
        self.player.update(ctx);

        let fullscreen_player = self.fullscreen && self.tab == Tab::Player;
        if self.fullscreen && self.tab != Tab::Player {
            self.set_fullscreen(ctx, false);
        }

        let mut action = None;
        if fullscreen_player {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(egui::Color32::BLACK).inner_margin(egui::Margin::same(6.0_f32)))
                .show(ctx, |ui| {
                    action = self.player_ui.show(
                        ui,
                        &mut self.player,
                        true,
                        &mut self.settings.player_controller_speaker,
                        &mut self.settings.player_controller_speaker_volume,
                    );
                });
        } else {
            self.top_bar(ctx, snap.as_ref());
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(theme::BG).inner_margin(egui::Margin::symmetric(14.0_f32, 8.0_f32)))
                .show(ctx, |ui| match self.tab {
                    Tab::Controller => {
                        let driving = self.settings.haptics.enabled;
                        self.controller_ui.show(
                            ui,
                            &self.hid,
                            snap.as_ref(),
                            &mut self.settings,
                            &self.haptic.shared,
                            driving,
                            &self.overclock,
                        );
                    }
                    Tab::Haptics => {
                        haptics::show(
                            ui,
                            &mut self.settings.haptics,
                            &self.haptic.shared,
                            snap.is_some(),
                            self.player.playing,
                        );
                    }
                    Tab::Player => {
                        action = self.player_ui.show(
                            ui,
                            &mut self.player,
                            false,
                            &mut self.settings.player_controller_speaker,
                            &mut self.settings.player_controller_speaker_volume,
                        );
                    }
                });
        }
        match action {
            Some(PlayerAction::OpenDialog(kind)) => self.open_dialog(kind),
            Some(PlayerAction::ToggleFullscreen) => {
                let on = !self.fullscreen;
                self.set_fullscreen(ctx, on);
            }
            None => {}
        }

        self.sync_settings();

        let busy = snap.is_some() || self.settings.haptics.enabled || self.player.playing;
        ctx.request_repaint_after(Duration::from_millis(if busy { 16 } else { 250 }));
    }
}

impl Drop for StudioApp {
    fn drop(&mut self) {
        // Arrêt explicite des processus FFmpeg et sauvegarde finale des réglages.
        self.player.stop();
        self.settings.player_volume = self.player.volume;
        self.settings.player_muted = self.player.muted;
        if self.settings != self.saved {
            let _ = self.settings.save();
        }
    }
}
