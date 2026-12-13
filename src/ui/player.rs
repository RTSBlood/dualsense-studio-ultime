//! Onglet « Lecteur multimédia ».

use std::path::Path;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Vec2};

use crate::media::player::{AudioSel, MediaPlayer, SubSel, AUDIO_EXTENSIONS, SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS};
use crate::media::subtitles::format_time;
use crate::theme::{self, MUTED, PRIMARY, TEXT};

/// Demande d'ouverture d'une boîte de dialogue (exécutée hors du thread UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Media,
    ExternalAudio,
    ExternalSubtitles,
}

pub struct PlayerUi {
    seek_preview: Option<f64>,
}

pub enum PlayerAction {
    OpenDialog(DialogKind),
    ToggleFullscreen,
}

impl PlayerUi {
    pub fn new() -> Self {
        Self { seek_preview: None }
    }

    /// Affiche l'onglet. `fullscreen` : vidéo seule, contrôles minimaux.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        player: &mut MediaPlayer,
        fullscreen: bool,
        speaker_on: &mut bool,
        speaker_volume: &mut u8,
    ) -> Option<PlayerAction> {
        let mut action = None;

        if !player.tools.ready() {
            theme::card(ui, "Lecteur indisponible", |ui| {
                let missing = player.tools.missing();
                let list = missing.join(" et ");
                let verb = if missing.len() > 1 { "sont introuvables" } else { "est introuvable" };
                ui.label(RichText::new(format!("{list} {verb} à côté de dualsense-studio-ultime.exe.")).color(theme::ORANGE).strong());
                ui.label(format!("Dossier attendu : {}", player.tools.dir.display()));
                ui.label(
                    RichText::new(
                        "Copiez ffmpeg.exe et ffprobe.exe dans ce dossier puis cliquez sur « Re-scanner ». \
                         La manette et le moteur haptique restent pleinement utilisables.",
                    )
                    .color(MUTED),
                );
                ui.add_space(6.0_f32);
                if ui.button("Re-scanner").clicked() {
                    player.rescan();
                }
            });
            return None;
        }

        if !fullscreen {
            ui.horizontal_wrapped(|ui| {
                if ui.button("📂 Ouvrir un média…").clicked() {
                    action = Some(PlayerAction::OpenDialog(DialogKind::Media));
                }
                let has_media = player.info.is_some();
                if ui.add_enabled(has_media, egui::Button::new("Ajouter audio externe…")).clicked() {
                    action = Some(PlayerAction::OpenDialog(DialogKind::ExternalAudio));
                }
                if ui.add_enabled(has_media, egui::Button::new("Ajouter sous-titres externes…")).clicked() {
                    action = Some(PlayerAction::OpenDialog(DialogKind::ExternalSubtitles));
                }
                ui.label(RichText::new("ou glissez-déposez vos fichiers dans la fenêtre").color(MUTED).small());
            });
            if let Some(e) = player.error.clone() {
                ui.horizontal(|ui| {
                    theme::warning_banner(ui, &e);
                });
                if ui.small_button("Masquer le message").clicked() {
                    player.error = None;
                }
            }
            if let Some(e) = player.pipeline_errors() {
                ui.label(RichText::new(format!("FFmpeg a signalé : {e}")).color(theme::ORANGE).small());
            }
            ui.add_space(4.0_f32);
        }

        // ---- zone vidéo
        let controls_h = if fullscreen { 46.0_f32 } else { 184.0_f32 };
        let avail = ui.available_size();
        let video_h = (avail.y - controls_h).max(120.0_f32);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail.x, video_h), Sense::click());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, if fullscreen { 0.0_f32 } else { 12.0_f32 }, Color32::BLACK);

        let mut video_rect = rect;
        if let (Some(tex), Some([w, h])) = (&player.texture, player.frame_size) {
            let ar = w as f32 / h.max(1) as f32;
            let mut size = Vec2::new(rect.width(), rect.width() / ar);
            if size.y > rect.height() {
                size = Vec2::new(rect.height() * ar, rect.height());
            }
            video_rect = Rect::from_center_size(rect.center(), size);
            painter.image(
                tex.id(),
                video_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0_f32, 1.0_f32)),
                Color32::WHITE,
            );
        } else {
            let msg = if let Some(p) = &player.probing {
                format!("Analyse de {}…", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            } else if player.info.as_ref().is_some_and(|i| i.video.is_none()) {
                "Fichier audio — aucune image à afficher".to_owned()
            } else {
                "Aucun média ouvert".to_owned()
            };
            painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(18.0_f32), MUTED);
        }

        if let Some(text) = player.subtitle_text() {
            draw_subtitle(&painter, video_rect, &text);
        }
        if player.cues_loading {
            painter.text(
                rect.left_top() + Vec2::new(12.0_f32, 12.0_f32),
                Align2::LEFT_TOP,
                "Extraction des sous-titres…",
                FontId::proportional(13.0_f32),
                MUTED,
            );
        }
        if resp.double_clicked() {
            action = Some(PlayerAction::ToggleFullscreen);
        } else if resp.clicked() {
            player.toggle();
        }

        // ---- barre de transport
        let dur = player.duration();
        let now = player.current_time();
        ui.add_space(6.0_f32);
        ui.horizontal(|ui| {
            let label = if player.playing { "⏸ Pause" } else { "▶ Lecture" };
            if ui.add_enabled(player.info.is_some(), egui::Button::new(label)).clicked() {
                player.toggle();
            }
            if ui.add_enabled(player.info.is_some(), egui::Button::new("−5 s")).clicked() {
                player.seek_relative(-5.0_f64);
            }
            if ui.add_enabled(player.info.is_some(), egui::Button::new("+5 s")).clicked() {
                player.seek_relative(5.0_f64);
            }
            let shown = self.seek_preview.unwrap_or(now);
            ui.label(RichText::new(format!("{} / {}", format_time(shown), format_time(dur))).monospace());

            // Contrôles de droite placés d'abord (de droite à gauche) : la barre de
            // progression prend la place restante, rien n'est rogné.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(if fullscreen { "Quitter le plein écran" } else { "Plein écran" }).clicked() {
                    action = Some(PlayerAction::ToggleFullscreen);
                }
                ui.checkbox(&mut player.muted, "Muet");
                ui.spacing_mut().slider_width = 100.0_f32;
                ui.add(egui::Slider::new(&mut player.volume, 0.0_f32..=1.0_f32).show_value(false));
                ui.label("Volume");

                let bar_w = (ui.available_width() - 12.0_f32).max(60.0_f32);
                let mut t = shown;
                let resp = ui
                    .add_enabled_ui(player.info.is_some() && dur > 0.0_f64, |ui| {
                        ui.spacing_mut().slider_width = bar_w;
                        ui.add(egui::Slider::new(&mut t, 0.0_f64..=dur.max(0.001_f64)).show_value(false))
                    })
                    .inner;
                if resp.dragged() || resp.is_pointer_button_down_on() {
                    self.seek_preview = Some(t);
                } else if resp.changed() {
                    player.seek(t);
                    self.seek_preview = None;
                } else if let Some(target) = self.seek_preview.take() {
                    player.seek(target);
                }
            });
        });

        if fullscreen {
            return action;
        }

        // ---- son sur la manette
        ui.add_space(4.0_f32);
        ui.horizontal(|ui| {
            ui.checkbox(speaker_on, "🎮 Son du lecteur sur la manette (haut-parleur ou casque branché)");
            if *speaker_on {
                ui.spacing_mut().slider_width = 140.0_f32;
                ui.add(egui::Slider::new(speaker_volume, 0..=100).suffix(" %").text("Volume manette"));
            }
        });

        // ---- pistes
        ui.add_space(4.0_f32);
        ui.horizontal_wrapped(|ui| {
            let Some(info) = player.info.clone() else {
                ui.label(
                    RichText::new(format!(
                        "Formats : vidéo ({}) · audio externe ({}) · sous-titres ({})",
                        VIDEO_EXTENSIONS.join(", "),
                        AUDIO_EXTENSIONS.join(", "),
                        SUBTITLE_EXTENSIONS.join(", ")
                    ))
                    .color(MUTED)
                    .small(),
                );
                return;
            };

            // Piste audio
            let audio_label = match &player.audio_sel {
                AudioSel::None => "Aucune".to_owned(),
                AudioSel::Embedded(idx) => info
                    .audio
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.index == *idx)
                    .map(|(n, a)| a.label(n))
                    .unwrap_or_default(),
                AudioSel::External(i) => player.external_audio.get(*i).map(|a| file_label(&a.path)).unwrap_or_default(),
            };
            let mut audio_sel = player.audio_sel.clone();
            ui.label(RichText::new("Piste audio").color(PRIMARY).strong());
            egui::ComboBox::new("audio_track", "")
                .selected_text(audio_label)
                .width(300.0_f32)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut audio_sel, AudioSel::None, "Aucune");
                    for (n, a) in info.audio.iter().enumerate() {
                        ui.selectable_value(&mut audio_sel, AudioSel::Embedded(a.index), a.label(n));
                    }
                    for (i, a) in player.external_audio.iter().enumerate() {
                        ui.selectable_value(&mut audio_sel, AudioSel::External(i), format!("Externe — {}", file_label(&a.path)));
                    }
                });
            if audio_sel != player.audio_sel {
                player.select_audio(audio_sel);
            }

            // Sous-titres
            let sub_label = match &player.sub_sel {
                SubSel::None => "Désactivés".to_owned(),
                SubSel::Embedded(i) => info.subtitles.get(*i).map(|s| s.label()).unwrap_or_default(),
                SubSel::External(i) => player
                    .external_subs
                    .get(*i)
                    .map(|s| format!("{} · {}", file_label(&s.path), s.kind.label_fr()))
                    .unwrap_or_default(),
            };
            let mut sub_sel = player.sub_sel.clone();
            ui.label(RichText::new("Sous-titres").color(PRIMARY).strong());
            egui::ComboBox::new("sub_track", "")
                .selected_text(sub_label)
                .width(320.0_f32)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut sub_sel, SubSel::None, "Désactivés");
                    for (i, s) in info.subtitles.iter().enumerate() {
                        ui.selectable_value(&mut sub_sel, SubSel::Embedded(i), s.label());
                    }
                    for (i, s) in player.external_subs.iter().enumerate() {
                        ui.selectable_value(
                            &mut sub_sel,
                            SubSel::External(i),
                            format!("Externe — {} · {}", file_label(&s.path), s.kind.label_fr()),
                        );
                    }
                });
            if sub_sel != player.sub_sel {
                player.select_subtitles(sub_sel);
            }
        });

        if let Some(info) = &player.info {
            let mut details = format!("{} · {} · {}", file_label(&info.path), info.format_name, format_time(info.duration));
            if let Some(v) = &info.video {
                details.push_str(&format!(" · vidéo {} {}×{} @ {:.3} i/s", v.codec.to_uppercase(), v.width, v.height, v.fps));
            }
            if let Some(dev) = &player.audio_device {
                details.push_str(&format!(" · sortie : {dev}"));
            }
            ui.label(RichText::new(details).color(MUTED).small());
            ui.label(
                RichText::new("Raccourcis : Espace = lecture/pause · ←/→ = ±5 s · F = plein écran · Échap = quitter le plein écran")
                    .color(MUTED)
                    .small(),
            );
        }
        action
    }
}

fn file_label(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// Sous-titres texte natifs : contour noir + texte blanc, ancrés en bas de l'image.
fn draw_subtitle(painter: &egui::Painter, video_rect: Rect, text: &str) {
    let size = (video_rect.height() * 0.048_f32).clamp(16.0_f32, 54.0_f32);
    let font = FontId::proportional(size);
    let galley = painter.layout(text.to_owned(), font.clone(), TEXT, video_rect.width() * 0.9_f32);
    let pos = Pos2::new(
        video_rect.center().x - galley.size().x / 2.0_f32,
        video_rect.bottom() - galley.size().y - video_rect.height() * 0.06_f32,
    );
    let bg = Rect::from_min_size(pos, galley.size()).expand(6.0_f32);
    painter.rect_filled(bg, 6.0_f32, Color32::from_black_alpha(110));
    let outline = painter.layout(text.to_owned(), font, Color32::BLACK, video_rect.width() * 0.9_f32);
    let o = (size / 18.0_f32).max(1.0_f32);
    for d in [Vec2::new(-o, 0.0_f32), Vec2::new(o, 0.0_f32), Vec2::new(0.0_f32, -o), Vec2::new(0.0_f32, o)] {
        painter.galley(pos + d, outline.clone(), Color32::BLACK);
    }
    painter.galley(pos, galley, TEXT);
}
