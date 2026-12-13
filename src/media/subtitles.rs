//! Sous-titres texte (SRT / WebVTT) rendus nativement, classification des
//! formats et échappement des valeurs de filtres FFmpeg. Sans dépendance externe.

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Mode de rendu d'une piste de sous-titres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubKind {
    /// Texte simple rendu en surimpression egui (SRT, VTT, mov_text…).
    Text,
    /// Texte stylé incrusté par libass (filtre `subtitles`).
    Styled,
    /// Image (PGS, VobSub, DVB) incrustée par le filtre `overlay`.
    Bitmap,
}

impl SubKind {
    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Text => "texte natif",
            Self::Styled => "ASS/SSA incrusté",
            Self::Bitmap => "image incrustée",
        }
    }
}

pub fn classify_codec(codec: &str) -> SubKind {
    match codec {
        "ass" | "ssa" => SubKind::Styled,
        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub" | "dvb_teletext" => SubKind::Bitmap,
        _ => SubKind::Text,
    }
}

pub fn classify_extension(ext: &str) -> Option<SubKind> {
    match ext.to_ascii_lowercase().as_str() {
        "srt" | "vtt" => Some(SubKind::Text),
        "ass" | "ssa" => Some(SubKind::Styled),
        _ => None,
    }
}

/// Décodage tolérant : UTF-8 (avec ou sans BOM), sinon Latin-1 / Windows-1252 approché.
pub fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// « 01:02:03,456 », « 01:02:03.456 » ou « 02:03.456 » (VTT) → secondes.
pub fn parse_timestamp(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.split_whitespace().next()?;
    let (hms, frac) = match s.rfind([',', '.']) {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => (s, "0"),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [m, s] => (0.0_f64, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    let digits = frac.trim();
    let ms = if digits.is_empty() {
        0.0_f64
    } else {
        digits.parse::<f64>().ok()? / 10f64.powi(digits.len() as i32)
    };
    Some(h * 3600.0_f64 + m * 60.0_f64 + sec + ms)
}

/// Retire balises HTML (`<i>`), blocs ASS (`{\an8}`) et sauts `\N`.
pub fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth_angle = false;
    let mut depth_brace = false;
    for c in s.chars() {
        match c {
            '<' => depth_angle = true,
            '>' if depth_angle => depth_angle = false,
            '{' => depth_brace = true,
            '}' if depth_brace => depth_brace = false,
            _ if depth_angle || depth_brace => {}
            _ => out.push(c),
        }
    }
    out.replace("\\N", "\n").replace("\\n", "\n").replace("&nbsp;", " ").replace("&amp;", "&").trim().to_owned()
}

/// Analyse SRT et WebVTT (les blocs sans ligne « --> » sont ignorés).
pub fn parse_cues(text: &str) -> Vec<Cue> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| l.trim().is_empty()).peekable();
        let mut timing: Option<&str> = None;
        // L'index SRT ou l'identifiant VTT optionnel précède la ligne de temps.
        for _ in 0..2 {
            match lines.peek() {
                Some(l) if l.contains("-->") => {
                    timing = lines.next();
                    break;
                }
                Some(_) => {
                    lines.next();
                }
                None => break,
            }
        }
        let Some(timing) = timing else { continue };
        let mut it = timing.split("-->");
        let (Some(a), Some(b)) = (it.next(), it.next()) else { continue };
        let (Some(start), Some(end)) = (parse_timestamp(a), parse_timestamp(b)) else { continue };
        let body: Vec<&str> = lines.collect();
        let txt = clean_text(&body.join("\n"));
        if !txt.is_empty() && end > start {
            cues.push(Cue { start, end, text: txt });
        }
    }
    cues.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    cues
}

/// Texte affiché à l'instant `t` (plusieurs répliques simultanées jointes).
pub fn active_text(cues: &[Cue], t: f64) -> Option<String> {
    // Première réplique qui commence après t.
    let upper = cues.partition_point(|c| c.start <= t);
    let mut lines: Vec<&str> = Vec::new();
    // On remonte un peu pour attraper les répliques longues qui se chevauchent.
    let from = upper.saturating_sub(16);
    for c in &cues[from..upper] {
        if c.end > t {
            lines.push(&c.text);
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// Échappement d'une valeur d'option de filtre FFmpeg, sur les deux niveaux :
/// 1) valeur d'option (`\ ' :`), 2) graphe de filtres (`\ ' , ; [ ]`).
pub fn escape_filter_value(s: &str) -> String {
    let mut level1 = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if matches!(c, '\\' | '\'' | ':') {
            level1.push('\\');
        }
        level1.push(c);
    }
    let mut level2 = String::with_capacity(level1.len() * 2);
    for c in level1.chars() {
        if matches!(c, '\\' | '\'' | ',' | ';' | '[' | ']') {
            level2.push('\\');
        }
        level2.push(c);
    }
    level2
}

pub fn format_time(t: f64) -> String {
    let t = if t.is_finite() && t > 0.0_f64 { t } else { 0.0_f64 };
    let total = t.floor() as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(parse_timestamp("00:01:02,500"), Some(62.5));
        assert_eq!(parse_timestamp("01:02.25"), Some(62.25));
        assert_eq!(parse_timestamp("00:00:01.000 align:start"), Some(1.0));
    }

    #[test]
    fn srt_and_vtt() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\n<i>Bonjour</i>\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,500\r\n{\\an8}Ligne 1\r\nLigne 2\r\n";
        let c = parse_cues(srt);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "Bonjour");
        assert_eq!(c[1].text, "Ligne 1\nLigne 2");
        assert_eq!(active_text(&c, 1.5).as_deref(), Some("Bonjour"));
        assert_eq!(active_text(&c, 2.5), None);

        let vtt = "WEBVTT\n\nintro\n00:01.000 --> 00:02.000\nSalut\n";
        let v = parse_cues(vtt);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].start, 1.0);
    }

    #[test]
    fn filter_escaping() {
        assert_eq!(escape_filter_value("a [1080p].mkv"), "a \\[1080p\\].mkv");
        assert_eq!(escape_filter_value("l'été"), "l\\\\\\'été");
        assert_eq!(escape_filter_value("a:b"), "a\\\\:b");
    }
}
