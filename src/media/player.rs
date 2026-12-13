//! Lecteur multimédia piloté par `ffmpeg.exe` en processus enfants.
//!
//! - Vidéo : `ffmpeg … -f rawvideo -pix_fmt rgba pipe:1`, images RGBA lues par un
//!   thread qui fabrique des `egui::ColorImage` (canal borné → contre-pression).
//! - Audio : `ffmpeg … -f f32le -ac 2 -ar <taux> pipe:1` vers la file de `AudioOutput`.
//! - Horloge maîtresse : trames audio consommées par le périphérique de sortie.
//! - Pause, recherche et changement de piste tuent les processus (`kill` + `wait`)
//!   puis relancent le pipeline à l'horodatage courant (`-ss`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use eframe::egui;

use super::ffmpeg::{command, probe, FfmpegTools, MediaInfo};
use super::subtitles::{classify_extension, decode_text, escape_filter_value, parse_cues, Cue, SubKind};
use crate::audio::engine::HapticShared;
use crate::audio::output::AudioOutput;
use crate::audio::AudioChunk;

/// Largeur maximale des images transférées (performances du transfert RGBA).
const MAX_VIDEO_WIDTH: u32 = 1920;
/// Taille maximale de la file audio : 0,75 s.
const AUDIO_QUEUE_SECONDS: f32 = 0.75_f32;

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "mov", "avi", "webm", "ts", "m2ts", "mts", "wmv", "flv", "mpg", "mpeg", "ogv",
];
pub const AUDIO_EXTENSIONS: &[&str] = &["mka", "flac", "opus", "aac", "mp3", "wav", "ogg", "m4a", "ac3", "eac3", "dts"];
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt"];

pub fn extension_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

#[derive(Clone, Debug)]
pub struct ExternalAudio {
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ExternalSub {
    pub path: PathBuf,
    pub kind: SubKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AudioSel {
    None,
    /// Index absolu du flux dans le fichier principal.
    Embedded(usize),
    /// Index dans `external_audio`.
    External(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum SubSel {
    None,
    /// Index dans `MediaInfo::subtitles`.
    Embedded(usize),
    /// Index dans `external_subs`.
    External(usize),
}

pub struct VideoFrame {
    pub pts: f64,
    pub image: egui::ColorImage,
}

struct ProcSlot {
    child: Arc<Mutex<Option<Child>>>,
}

impl ProcSlot {
    fn kill(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

struct Pipeline {
    stop: Arc<AtomicBool>,
    procs: Vec<ProcSlot>,
    threads: Vec<JoinHandle<()>>,
    video_rx: Option<Receiver<VideoFrame>>,
    video_eof: Arc<AtomicBool>,
    audio_eof: Arc<AtomicBool>,
    has_audio: bool,
    start_pos: f64,
    wall_start: Instant,
    errors: Arc<Mutex<String>>,
    single_frame: bool,
}

impl Pipeline {
    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Libère un éventuel envoi bloqué du lecteur vidéo.
        self.video_rx = None;
        for p in &self.procs {
            p.kill();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

enum Pending {
    Probe(Receiver<Result<MediaInfo, String>>),
    Cues(Receiver<Result<Vec<Cue>, String>>),
}

pub struct MediaPlayer {
    pub tools: FfmpegTools,
    pub info: Option<MediaInfo>,
    pub probing: Option<PathBuf>,
    pub external_audio: Vec<ExternalAudio>,
    pub external_subs: Vec<ExternalSub>,
    pub audio_sel: AudioSel,
    pub sub_sel: SubSel,
    pub playing: bool,
    pub volume: f32,
    pub muted: bool,
    pub error: Option<String>,
    pub audio_device: Option<String>,
    pub cues_loading: bool,
    pub texture: Option<egui::TextureHandle>,
    pub frame_size: Option<[usize; 2]>,
    position: f64,
    pipeline: Option<Pipeline>,
    pending: Vec<Pending>,
    cues: Vec<Cue>,
    next_frame: Option<VideoFrame>,
    audio_out: Option<AudioOutput>,
    audio_out_error: Option<String>,
    haptic_tx: Sender<AudioChunk>,
    haptic: Arc<HapticShared>,
    temp_dir: PathBuf,
}

impl MediaPlayer {
    pub fn new(haptic_tx: Sender<AudioChunk>, haptic: Arc<HapticShared>, volume: f32, muted: bool) -> Self {
        let temp_dir = std::env::temp_dir().join("dualsense-studio-ultime");
        Self {
            tools: FfmpegTools::scan(),
            info: None,
            probing: None,
            external_audio: Vec::new(),
            external_subs: Vec::new(),
            audio_sel: AudioSel::None,
            sub_sel: SubSel::None,
            playing: false,
            volume,
            muted,
            error: None,
            audio_device: None,
            cues_loading: false,
            texture: None,
            frame_size: None,
            position: 0.0_f64,
            pipeline: None,
            pending: Vec::new(),
            cues: Vec::new(),
            next_frame: None,
            audio_out: None,
            audio_out_error: None,
            haptic_tx,
            haptic,
            temp_dir,
        }
    }

    pub fn rescan(&mut self) {
        self.tools = FfmpegTools::scan();
    }

    pub fn duration(&self) -> f64 {
        self.info.as_ref().map(|i| i.duration).unwrap_or(0.0_f64)
    }

    pub fn current_time(&self) -> f64 {
        match (&self.pipeline, self.playing) {
            (Some(p), true) => {
                let t = if p.has_audio {
                    match &self.audio_out {
                        Some(out) => {
                            p.start_pos
                                + out.shared.played_frames.load(Ordering::Relaxed) as f64 / out.sample_rate as f64
                        }
                        None => p.start_pos + p.wall_start.elapsed().as_secs_f64(),
                    }
                } else {
                    p.start_pos + p.wall_start.elapsed().as_secs_f64()
                };
                let d = self.duration();
                if d > 0.0_f64 {
                    t.min(d)
                } else {
                    t
                }
            }
            _ => self.position,
        }
    }

    pub fn subtitle_text(&self) -> Option<String> {
        if self.cues.is_empty() {
            return None;
        }
        super::subtitles::active_text(&self.cues, self.current_time())
    }

    pub fn pipeline_errors(&self) -> Option<String> {
        let p = self.pipeline.as_ref()?;
        let e = p.errors.lock().ok()?.trim().to_owned();
        if e.is_empty() {
            None
        } else {
            Some(e)
        }
    }

    // ------------------------------------------------------------------ ouverture

    pub fn open(&mut self, path: PathBuf) {
        let Some(ffprobe) = self.tools.ffprobe.clone() else {
            self.error = Some("ffprobe.exe est introuvable à côté de l'exécutable.".to_owned());
            return;
        };
        let path = std::path::absolute(&path).unwrap_or(path);
        self.stop();
        self.pending.clear();
        self.info = None;
        self.external_audio.clear();
        self.external_subs.clear();
        self.audio_sel = AudioSel::None;
        self.sub_sel = SubSel::None;
        self.cues.clear();
        self.texture = None;
        self.frame_size = None;
        self.position = 0.0_f64;
        self.error = None;
        self.probing = Some(path.clone());
        let (tx, rx) = bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(probe(&ffprobe, &path));
        });
        self.pending.push(Pending::Probe(rx));
    }

    pub fn add_external_audio(&mut self, path: PathBuf) {
        if self.info.is_none() {
            self.open(path);
            return;
        }
        let path = std::path::absolute(&path).unwrap_or(path);
        self.external_audio.push(ExternalAudio { path });
        self.select_audio(AudioSel::External(self.external_audio.len() - 1));
    }

    pub fn add_external_subtitles(&mut self, path: PathBuf) {
        let Some(kind) = classify_extension(&extension_of(&path)) else {
            self.error = Some("Format de sous-titres non pris en charge (.srt, .ass, .ssa, .vtt).".to_owned());
            return;
        };
        self.external_subs.push(ExternalSub { path, kind });
        self.select_subtitles(SubSel::External(self.external_subs.len() - 1));
    }

    /// Ouvre un fichier selon son extension (glisser-déposer).
    pub fn open_by_extension(&mut self, path: PathBuf) {
        let ext = extension_of(&path);
        if SUBTITLE_EXTENSIONS.contains(&ext.as_str()) {
            if self.info.is_some() {
                self.add_external_subtitles(path);
            } else {
                self.error = Some("Ouvrez d'abord une vidéo avant d'ajouter des sous-titres.".to_owned());
            }
        } else if AUDIO_EXTENSIONS.contains(&ext.as_str()) && self.info.is_some() {
            self.add_external_audio(path);
        } else {
            self.open(path);
        }
    }

    // ------------------------------------------------------------------ sélection

    pub fn select_audio(&mut self, sel: AudioSel) {
        if self.audio_sel == sel {
            return;
        }
        self.audio_sel = sel;
        self.restart_if_playing();
    }

    pub fn select_subtitles(&mut self, sel: SubSel) {
        if self.sub_sel == sel {
            return;
        }
        let was_burned = self.burn_spec().is_some();
        self.sub_sel = sel;
        self.cues.clear();
        self.cues_loading = false;
        self.pending.retain(|p| !matches!(p, Pending::Cues(_)));

        match self.sub_sel.clone() {
            SubSel::External(i) => {
                if let Some(s) = self.external_subs.get(i) {
                    if s.kind == SubKind::Text {
                        match std::fs::read(&s.path) {
                            Ok(bytes) => self.cues = parse_cues(&decode_text(&bytes)),
                            Err(e) => self.error = Some(format!("Lecture des sous-titres impossible : {e}")),
                        }
                    }
                }
            }
            SubSel::Embedded(i) => {
                let info = self.info.as_ref().and_then(|m| m.subtitles.get(i).map(|s| (m.path.clone(), s.clone())));
                if let (Some((path, s)), Some(ffmpeg)) = (info, self.tools.ffmpeg.clone()) {
                    if s.kind == SubKind::Text {
                        self.cues_loading = true;
                        let (tx, rx) = bounded(1);
                        std::thread::spawn(move || {
                            let _ = tx.send(extract_text_subtitles(&ffmpeg, &path, s.index));
                        });
                        self.pending.push(Pending::Cues(rx));
                    }
                }
            }
            SubSel::None => {}
        }

        // Le flux vidéo n'est relancé que si l'incrustation change.
        if was_burned || self.burn_spec().is_some() {
            self.restart_if_playing();
            if !self.playing && self.info.is_some() {
                self.preview_frame();
            }
        }
    }

    // ------------------------------------------------------------------ transport

    pub fn play(&mut self) {
        if self.info.is_none() || self.playing {
            return;
        }
        let d = self.duration();
        if d > 0.0_f64 && self.position >= d - 0.05_f64 {
            self.position = 0.0_f64;
        }
        self.playing = true;
        self.start_pipeline(self.position, false);
    }

    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        self.position = self.current_time();
        self.playing = false;
        if let Some(out) = &self.audio_out {
            out.shared.paused.store(true, Ordering::SeqCst);
        }
        self.kill_pipeline();
    }

    pub fn toggle(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&mut self, t: f64) {
        if self.info.is_none() {
            return;
        }
        let d = self.duration();
        let t = if d > 0.0_f64 { t.clamp(0.0_f64, (d - 0.1_f64).max(0.0_f64)) } else { t.max(0.0_f64) };
        self.position = t;
        if self.playing {
            self.start_pipeline(t, false);
        } else {
            self.preview_frame();
        }
    }

    pub fn seek_relative(&mut self, dt: f64) {
        let t = self.current_time() + dt;
        self.seek(t);
    }

    pub fn stop(&mut self) {
        self.playing = false;
        if let Some(out) = &self.audio_out {
            out.shared.paused.store(true, Ordering::SeqCst);
        }
        self.kill_pipeline();
    }

    fn restart_if_playing(&mut self) {
        if self.playing {
            let t = self.current_time();
            self.position = t;
            self.start_pipeline(t, false);
        }
    }

    fn preview_frame(&mut self) {
        let t = self.position;
        self.start_pipeline(t, true);
    }

    fn kill_pipeline(&mut self) {
        self.next_frame = None;
        if let Some(p) = self.pipeline.take() {
            p.shutdown();
        }
    }

    // ------------------------------------------------------------------ boucle UI

    /// À appeler à chaque image de l'UI : résultats asynchrones, image courante, fin de lecture.
    pub fn update(&mut self, ctx: &egui::Context) {
        self.poll_pending();

        if let Some(out) = &self.audio_out {
            out.shared.volume.store(self.volume.clamp(0.0_f32, 1.0_f32));
            out.shared.muted.store(self.muted, Ordering::Relaxed);
        }

        let clock = self.current_time();
        let rx = self.pipeline.as_ref().and_then(|p| p.video_rx.clone());
        let single = self.pipeline.as_ref().is_some_and(|p| p.single_frame);
        let mut latest: Option<VideoFrame> = None;
        if let Some(rx) = rx {
            loop {
                if self.next_frame.is_none() {
                    match rx.try_recv() {
                        Ok(f) => self.next_frame = Some(f),
                        Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                    }
                }
                let due = single || self.next_frame.as_ref().is_some_and(|f| f.pts <= clock + 0.008_f64);
                if due {
                    latest = self.next_frame.take();
                } else {
                    break;
                }
            }
        }
        if let Some(f) = latest {
            self.frame_size = Some(f.image.size);
            match &mut self.texture {
                Some(t) => t.set(f.image, egui::TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("lecteur-video", f.image, egui::TextureOptions::LINEAR)),
            }
        }

        // Fin de lecture.
        if self.playing {
            if let Some(p) = &self.pipeline {
                let audio_done = !p.has_audio
                    || (p.audio_eof.load(Ordering::Relaxed)
                        && self.audio_out.as_ref().is_none_or(|o| o.shared.queued_frames() == 0));
                let video_done = p.video_rx.is_none()
                    || (p.video_eof.load(Ordering::Relaxed)
                        && self.next_frame.is_none()
                        && p.video_rx.as_ref().is_none_or(|r| r.is_empty()));
                if audio_done && video_done {
                    let d = self.duration();
                    self.stop();
                    self.position = if d > 0.0_f64 { d } else { clock };
                }
            }
            ctx.request_repaint();
        }
    }

    fn poll_pending(&mut self) {
        let mut probe_results = Vec::new();
        let mut cue_results = Vec::new();
        self.pending.retain(|p| match p {
            Pending::Probe(rx) => match rx.try_recv() {
                Ok(r) => {
                    probe_results.push(r);
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            },
            Pending::Cues(rx) => match rx.try_recv() {
                Ok(r) => {
                    cue_results.push(r);
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            },
        });
        for r in probe_results {
            self.probing = None;
            match r {
                Ok(info) => {
                    self.audio_sel = info
                        .audio
                        .iter()
                        .find(|a| a.default)
                        .or_else(|| info.audio.first())
                        .map(|a| AudioSel::Embedded(a.index))
                        .unwrap_or(AudioSel::None);
                    let forced_sub = info.subtitles.iter().position(|s| s.forced);
                    self.info = Some(info);
                    if let Some(i) = forced_sub {
                        self.select_subtitles(SubSel::Embedded(i));
                    }
                    self.play();
                }
                Err(e) => self.error = Some(e),
            }
        }
        for r in cue_results {
            self.cues_loading = false;
            match r {
                Ok(c) => self.cues = c,
                Err(e) => self.error = Some(e),
            }
        }
    }

    // ------------------------------------------------------------------ pipeline

    fn ensure_audio_output(&mut self) {
        if self.audio_out.is_some() || self.audio_out_error.is_some() {
            return;
        }
        match AudioOutput::start(self.haptic_tx.clone(), self.haptic.clone()) {
            Ok(o) => {
                self.audio_device = Some(o.device_name.clone());
                self.audio_out = Some(o);
            }
            Err(e) => {
                self.error = Some(format!("Sortie audio indisponible ({e}) : lecture vidéo seule."));
                self.audio_out_error = Some(e);
            }
        }
    }

    /// (fichier d'entrée, spécificateur -map) de la piste audio sélectionnée.
    fn audio_input(&self) -> Option<(PathBuf, String)> {
        let info = self.info.as_ref()?;
        match &self.audio_sel {
            AudioSel::None => None,
            AudioSel::Embedded(idx) => Some((info.path.clone(), format!("0:{idx}"))),
            AudioSel::External(i) => self.external_audio.get(*i).map(|a| (a.path.clone(), "0:a:0".to_owned())),
        }
    }

    /// Incrustation demandée : (filtre de sous-titres stylés, flux image) — un seul des deux.
    fn burn_spec(&self) -> Option<BurnSpec> {
        let info = self.info.as_ref()?;
        match &self.sub_sel {
            SubSel::None => None,
            SubSel::Embedded(i) => {
                let s = info.subtitles.get(*i)?;
                match s.kind {
                    SubKind::Text => None,
                    SubKind::Styled => Some(BurnSpec::StyledEmbedded { rel_index: s.rel_index }),
                    SubKind::Bitmap => Some(BurnSpec::Bitmap { stream_index: s.index }),
                }
            }
            SubSel::External(i) => {
                let s = self.external_subs.get(*i)?;
                match s.kind {
                    SubKind::Styled => Some(BurnSpec::StyledExternal { path: s.path.clone() }),
                    _ => None,
                }
            }
        }
    }

    fn start_pipeline(&mut self, pos: f64, single_frame: bool) {
        self.kill_pipeline();
        let Some(info) = self.info.clone() else { return };
        let Some(ffmpeg) = self.tools.ffmpeg.clone() else {
            self.error = Some("ffmpeg.exe est introuvable à côté de l'exécutable.".to_owned());
            self.playing = false;
            return;
        };
        if single_frame && info.video.is_none() {
            return;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let errors = Arc::new(Mutex::new(String::new()));
        let video_eof = Arc::new(AtomicBool::new(false));
        let audio_eof = Arc::new(AtomicBool::new(false));
        let mut procs = Vec::new();
        let mut threads = Vec::new();
        let mut has_audio = false;
        let mut video_rx = None;

        // ---- audio
        if !single_frame {
            if let Some((input, map)) = self.audio_input() {
                self.ensure_audio_output();
                if let Some(out) = &self.audio_out {
                    out.shared.paused.store(true, Ordering::SeqCst);
                    out.shared.reset();
                    let rate = out.sample_rate;
                    let mut cmd = command(&ffmpeg);
                    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
                    if pos > 0.0_f64 {
                        cmd.args(["-ss", &format!("{pos:.3}")]);
                    }
                    cmd.arg("-i").arg(&input);
                    cmd.args(["-map", &map, "-vn", "-sn", "-dn", "-ac", "2", "-ar", &rate.to_string()]);
                    cmd.args(["-f", "f32le", "pipe:1"]);
                    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
                    match cmd.spawn() {
                        Ok(mut child) => {
                            let stdout = child.stdout.take();
                            let stderr = child.stderr.take();
                            procs.push(ProcSlot { child: Arc::new(Mutex::new(Some(child))) });
                            if let Some(err) = stderr {
                                threads.push(spawn_stderr_collector(err, errors.clone()));
                            }
                            if let Some(stdout) = stdout {
                                let shared = out.shared.clone();
                                let stop = stop.clone();
                                let eof = audio_eof.clone();
                                let cap = (rate as f32 * 2.0_f32 * AUDIO_QUEUE_SECONDS) as usize;
                                threads.push(std::thread::spawn(move || {
                                    audio_reader(stdout, shared, stop, eof, cap)
                                }));
                                has_audio = true;
                            }
                        }
                        Err(e) => self.error = Some(format!("Lancement de ffmpeg (audio) impossible : {e}")),
                    }
                }
            }
        }

        // ---- vidéo
        if let Some(v) = &info.video {
            let (out_w, out_h) = output_size(v.width, v.height, v.sar);
            let scale = format!("scale={out_w}:{out_h}:flags=bicubic,setsar=1,fps={}", v.fps_expr);
            let mut cmd = command(&ffmpeg);
            cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
            if pos > 0.0_f64 {
                cmd.args(["-ss", &format!("{pos:.3}")]);
            }
            cmd.arg("-i").arg(&info.path);
            let shift = format!("setpts=PTS+{pos:.3}/TB");
            match self.burn_spec() {
                None => {
                    cmd.args(["-map", &format!("0:{}", v.index), "-vf", &scale]);
                }
                Some(BurnSpec::StyledEmbedded { rel_index }) => {
                    // Le filtre `subtitles` relit le fichier depuis le début : on recale les
                    // horodatages (setpts) autour de lui à cause du -ss en entrée.
                    let dir = info.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
                    let name = info.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    cmd.current_dir(dir);
                    let vf = format!(
                        "{shift},subtitles=filename={}:si={rel_index},setpts=PTS-STARTPTS,{scale}",
                        escape_filter_value(&name)
                    );
                    cmd.args(["-map", &format!("0:{}", v.index), "-vf", &vf]);
                }
                Some(BurnSpec::StyledExternal { path }) => {
                    // Copie sous un nom neutre dans un dossier temporaire : aucune lettre de
                    // lecteur ni caractère spécial à échapper dans le graphe de filtres.
                    let ext = extension_of(&path);
                    let name = format!("sous-titres-externes.{ext}");
                    let _ = std::fs::create_dir_all(&self.temp_dir);
                    if let Err(e) = std::fs::copy(&path, self.temp_dir.join(&name)) {
                        self.error = Some(format!("Copie des sous-titres impossible : {e}"));
                    }
                    cmd.current_dir(&self.temp_dir);
                    let vf = format!("{shift},subtitles=filename={name},setpts=PTS-STARTPTS,{scale}");
                    cmd.args(["-map", &format!("0:{}", v.index), "-vf", &vf]);
                }
                Some(BurnSpec::Bitmap { stream_index }) => {
                    let fc = format!("[0:{}][0:{stream_index}]overlay=eof_action=pass,{scale}[v]", v.index);
                    cmd.args(["-filter_complex", &fc, "-map", "[v]"]);
                }
            }
            cmd.args(["-an", "-sn", "-dn"]);
            if single_frame {
                cmd.args(["-frames:v", "1"]);
            }
            cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            match cmd.spawn() {
                Ok(mut child) => {
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();
                    procs.push(ProcSlot { child: Arc::new(Mutex::new(Some(child))) });
                    if let Some(err) = stderr {
                        threads.push(spawn_stderr_collector(err, errors.clone()));
                    }
                    if let Some(stdout) = stdout {
                        let (tx, rx) = bounded::<VideoFrame>(3);
                        let stop = stop.clone();
                        let eof = video_eof.clone();
                        let fps = v.fps;
                        threads.push(std::thread::spawn(move || {
                            video_reader(stdout, tx, stop, eof, out_w as usize, out_h as usize, pos, fps)
                        }));
                        video_rx = Some(rx);
                    }
                }
                Err(e) => self.error = Some(format!("Lancement de ffmpeg (vidéo) impossible : {e}")),
            }
        }

        if !single_frame && has_audio {
            if let Some(out) = &self.audio_out {
                out.shared.paused.store(false, Ordering::SeqCst);
            }
        }

        self.next_frame = None;
        self.pipeline = Some(Pipeline {
            stop,
            procs,
            threads,
            video_rx,
            video_eof,
            audio_eof,
            has_audio,
            start_pos: pos,
            wall_start: Instant::now(),
            errors,
            single_frame,
        });
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

enum BurnSpec {
    StyledEmbedded { rel_index: usize },
    StyledExternal { path: PathBuf },
    Bitmap { stream_index: usize },
}

/// Dimensions de sortie paires, aspect corrigé (SAR), largeur plafonnée.
pub fn output_size(w: u32, h: u32, sar: f64) -> (u32, u32) {
    let mut dw = (w as f64 * sar).round().max(2.0_f64);
    let mut dh = h as f64;
    if dw > MAX_VIDEO_WIDTH as f64 {
        dh = dh * MAX_VIDEO_WIDTH as f64 / dw;
        dw = MAX_VIDEO_WIDTH as f64;
    }
    let even = |v: f64| ((v / 2.0_f64).round() as u32 * 2).max(2);
    (even(dw), even(dh))
}

fn spawn_stderr_collector(mut err: std::process::ChildStderr, sink: Arc<Mutex<String>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        loop {
            match err.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut s) = sink.lock() {
                        s.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if s.len() > 4000 {
                            let cut = s.len() - 2000;
                            let cut = (cut..s.len()).find(|i| s.is_char_boundary(*i)).unwrap_or(s.len());
                            s.drain(..cut);
                        }
                    }
                }
            }
        }
    })
}

fn audio_reader(
    mut stdout: std::process::ChildStdout,
    shared: Arc<crate::audio::output::PlaybackShared>,
    stop: Arc<AtomicBool>,
    eof: Arc<AtomicBool>,
    capacity: usize,
) {
    let mut buf = vec![0u8; 16384];
    let mut carry: Vec<u8> = Vec::with_capacity(4);
    let mut samples: Vec<f32> = Vec::with_capacity(4096);
    while !stop.load(Ordering::Relaxed) {
        let n = match stdout.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        carry.extend_from_slice(&buf[..n]);
        let usable = carry.len() / 4 * 4;
        samples.clear();
        samples.extend(carry[..usable].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        carry.drain(..usable);

        let mut offset = 0;
        while offset < samples.len() && !stop.load(Ordering::Relaxed) {
            let room = shared.queue.lock().map(|q| capacity.saturating_sub(q.len())).unwrap_or(0);
            if room < 2 {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            let take = room.min(samples.len() - offset) & !1;
            let take = if take == 0 { 2.min(samples.len() - offset) } else { take };
            if let Ok(mut q) = shared.queue.lock() {
                q.extend(samples[offset..offset + take].iter().copied());
            }
            offset += take;
        }
    }
    eof.store(true, Ordering::SeqCst);
}

#[allow(clippy::too_many_arguments)]
fn video_reader(
    mut stdout: std::process::ChildStdout,
    tx: Sender<VideoFrame>,
    stop: Arc<AtomicBool>,
    eof: Arc<AtomicBool>,
    w: usize,
    h: usize,
    start: f64,
    fps: f64,
) {
    let frame_bytes = w * h * 4;
    let mut buf = vec![0u8; frame_bytes];
    let mut n: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &buf);
        let pts = start + n as f64 / fps.max(1.0_f64);
        n += 1;
        if tx.send(VideoFrame { pts, image }).is_err() {
            break;
        }
    }
    eof.store(true, Ordering::SeqCst);
}

fn extract_text_subtitles(ffmpeg: &Path, input: &Path, stream_index: usize) -> Result<Vec<Cue>, String> {
    let out = command(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i"])
        .arg(input)
        .args(["-map", &format!("0:{stream_index}"), "-f", "srt", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("Extraction des sous-titres impossible : {e}"))?;
    let cues = parse_cues(&decode_text(&out.stdout));
    if cues.is_empty() && !out.status.success() {
        return Err("FFmpeg n'a pas pu extraire cette piste de sous-titres.".to_owned());
    }
    Ok(cues)
}
