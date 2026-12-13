//! Détection et appel de `ffmpeg.exe` / `ffprobe.exe` placés à côté de l'exécutable.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::subtitles::{classify_codec, SubKind};

#[cfg(windows)]
const FFMPEG_NAME: &str = "ffmpeg.exe";
#[cfg(windows)]
const FFPROBE_NAME: &str = "ffprobe.exe";
#[cfg(not(windows))]
const FFMPEG_NAME: &str = "ffmpeg";
#[cfg(not(windows))]
const FFPROBE_NAME: &str = "ffprobe";

/// `CREATE_NO_WINDOW` : aucune console ne s'ouvre pour les processus enfants.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct FfmpegTools {
    pub dir: PathBuf,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

impl FfmpegTools {
    pub fn scan() -> Self {
        let dir = crate::config::exe_dir();
        let find = |name: &str| {
            let p = dir.join(name);
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        };
        Self { ffmpeg: find(FFMPEG_NAME), ffprobe: find(FFPROBE_NAME), dir }
    }

    pub fn ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ffprobe.is_some()
    }

    pub fn missing(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.ffmpeg.is_none() {
            v.push(FFMPEG_NAME);
        }
        if self.ffprobe.is_none() {
            v.push(FFPROBE_NAME);
        }
        v
    }
}

/// Commande sans fenêtre console, stdin fermé.
pub fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[derive(Clone, Debug)]
pub struct VideoStreamInfo {
    pub index: usize,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Fréquence d'images sous forme rationnelle acceptée par le filtre `fps`.
    pub fps_expr: String,
    pub fps: f64,
    /// Rapport d'aspect des pixels.
    pub sar: f64,
}

#[derive(Clone, Debug)]
pub struct AudioStreamInfo {
    pub index: usize,
    pub codec: String,
    pub channels: u32,
    pub layout: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub sample_rate: u32,
    pub default: bool,
}

#[derive(Clone, Debug)]
pub struct SubtitleStreamInfo {
    pub index: usize,
    /// Rang parmi les pistes de sous-titres (option `si` du filtre `subtitles`).
    pub rel_index: usize,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub kind: SubKind,
    pub default: bool,
    pub forced: bool,
}

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub format_name: String,
    pub duration: f64,
    pub video: Option<VideoStreamInfo>,
    pub audio: Vec<AudioStreamInfo>,
    pub subtitles: Vec<SubtitleStreamInfo>,
}

fn parse_rational(s: &str) -> Option<f64> {
    let mut it = s.split(['/', ':']);
    let a: f64 = it.next()?.trim().parse().ok()?;
    let b: f64 = match it.next() {
        Some(b) => b.trim().parse().ok()?,
        None => 1.0_f64,
    };
    if b == 0.0_f64 || a <= 0.0_f64 {
        None
    } else {
        Some(a / b)
    }
}

fn tag(stream: &Value, key: &str) -> Option<String> {
    stream
        .get("tags")
        .and_then(|t| t.get(key).or_else(|| t.get(key.to_uppercase().as_str())))
        .and_then(|v| v.as_str())
        .map(|s| s.to_owned())
        .filter(|s| !s.is_empty() && s != "und")
}

fn disposition(stream: &Value, key: &str) -> bool {
    stream.get("disposition").and_then(|d| d.get(key)).and_then(|v| v.as_i64()).unwrap_or(0) == 1
}

/// `ffprobe -v quiet -print_format json -show_format -show_streams <fichier>`.
/// Bloquant : à appeler depuis un thread de travail.
pub fn probe(ffprobe: &Path, path: &Path) -> Result<MediaInfo, String> {
    let out = command(ffprobe)
        .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("lancement de ffprobe impossible : {e}"))?;
    if !out.status.success() {
        return Err("ffprobe n'a pas pu analyser ce fichier (format non reconnu ?)".to_owned());
    }
    let json: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("réponse ffprobe illisible : {e}"))?;

    let format = json.get("format");
    let format_name = format
        .and_then(|f| f.get("format_long_name").or_else(|| f.get("format_name")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let mut duration = format
        .and_then(|f| f.get("duration"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0_f64);

    let mut video = None;
    let mut audio = Vec::new();
    let mut subtitles = Vec::new();
    let empty = Vec::new();
    let streams = json.get("streams").and_then(|s| s.as_array()).unwrap_or(&empty);
    for s in streams {
        let index = s.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let codec = s.get("codec_name").and_then(|v| v.as_str()).unwrap_or("?").to_owned();
        match s.get("codec_type").and_then(|v| v.as_str()) {
            Some("video") if video.is_none() && !disposition(s, "attached_pic") => {
                let width = s.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = s.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                if width == 0 || height == 0 {
                    continue;
                }
                let candidates = ["avg_frame_rate", "r_frame_rate"];
                let (fps_expr, fps) = candidates
                    .iter()
                    .filter_map(|k| s.get(*k).and_then(|v| v.as_str()))
                    .filter_map(|e| parse_rational(e).filter(|f| *f > 1.0_f64 && *f < 241.0_f64).map(|f| (e.to_owned(), f)))
                    .next()
                    .unwrap_or_else(|| ("30".to_owned(), 30.0_f64));
                let sar = s
                    .get("sample_aspect_ratio")
                    .and_then(|v| v.as_str())
                    .and_then(parse_rational)
                    .filter(|r| *r > 0.1_f64 && *r < 10.0_f64)
                    .unwrap_or(1.0_f64);
                video = Some(VideoStreamInfo { index, codec, width, height, fps_expr, fps, sar });
            }
            Some("audio") => {
                audio.push(AudioStreamInfo {
                    index,
                    codec,
                    channels: s.get("channels").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    layout: s.get("channel_layout").and_then(|v| v.as_str()).unwrap_or("").to_owned(),
                    language: tag(s, "language"),
                    title: tag(s, "title"),
                    sample_rate: s
                        .get("sample_rate")
                        .and_then(|v| v.as_str())
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                    default: disposition(s, "default"),
                });
            }
            Some("subtitle") => {
                let rel_index = subtitles.len();
                subtitles.push(SubtitleStreamInfo {
                    index,
                    rel_index,
                    kind: classify_codec(&codec),
                    codec,
                    language: tag(s, "language"),
                    title: tag(s, "title"),
                    default: disposition(s, "default"),
                    forced: disposition(s, "forced"),
                });
            }
            _ => {}
        }
        if duration <= 0.0_f64 {
            if let Some(d) = s.get("duration").and_then(|v| v.as_str()).and_then(|v| v.parse::<f64>().ok()) {
                duration = d;
            }
        }
    }

    if video.is_none() && audio.is_empty() {
        return Err("aucune piste vidéo ni audio exploitable dans ce fichier".to_owned());
    }
    Ok(MediaInfo { path: path.to_path_buf(), format_name, duration, video, audio, subtitles })
}

impl AudioStreamInfo {
    pub fn label(&self, n: usize) -> String {
        let mut s = format!("Piste {} — {}", n + 1, self.codec.to_uppercase());
        if !self.layout.is_empty() {
            s.push_str(&format!(" {}", self.layout));
        } else if self.channels > 0 {
            s.push_str(&format!(" {} canaux", self.channels));
        }
        if self.sample_rate > 0 {
            s.push_str(&format!(" {:.1} kHz", self.sample_rate as f32 / 1000.0_f32));
        }
        if self.default {
            s.push_str(" (par défaut)");
        }
        if let Some(l) = &self.language {
            s.push_str(&format!(" [{l}]"));
        }
        if let Some(t) = &self.title {
            s.push_str(&format!(" « {t} »"));
        }
        s
    }
}

impl SubtitleStreamInfo {
    pub fn label(&self) -> String {
        let mut s = format!("#{} — {}", self.rel_index + 1, self.codec);
        if let Some(l) = &self.language {
            s.push_str(&format!(" [{l}]"));
        }
        if let Some(t) = &self.title {
            s.push_str(&format!(" « {t} »"));
        }
        if self.forced {
            s.push_str(" (forcés)");
        }
        if self.default {
            s.push_str(" (par défaut)");
        }
        s.push_str(&format!(" · {}", self.kind.label_fr()));
        s
    }
}
