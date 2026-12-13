//! Réglages persistants (`config.json` à côté de l'exécutable).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioSource {
    /// Audio interne du PC (WASAPI Loopback).
    #[default]
    Loopback,
    /// Audio du lecteur intégré (PCM décodé par FFmpeg).
    Player,
}

/// Mode de restitution haptique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HapticMode {
    /// Signal audio envoyé tel quel aux actionneurs (comme le projet d'origine).
    #[default]
    Hd,
    /// Émulation de grondement (moteurs « lourd »/« léger » des anciennes manettes).
    Rumble,
}

/// Actionneurs ciblés en mode HD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HapticTarget {
    #[default]
    Both,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HapticSettings {
    pub enabled: bool,
    pub source: AudioSource,
    pub mode: HapticMode,
    pub target: HapticTarget,
    /// Gain du signal HD (multiplicateur avant conversion int8).
    pub hd_gain: f32,
    /// Bande passante du signal HD (Hz).
    pub hd_bandwidth_hz: f32,
    /// Fait aussi sortir le son de la source haptique sur la manette.
    pub controller_speaker: bool,
    /// Volume de ce son sur la manette (0..=100 %).
    pub controller_speaker_volume: u8,
    /// Gain global (multiplicateur).
    pub global_gain: f32,
    /// Gain du moteur gauche (basses).
    pub left_gain: f32,
    /// Gain du moteur droit (aigus).
    pub right_gain: f32,
    /// Fréquence de coupure du filtre de séparation (Hz).
    pub crossover_hz: f32,
    /// Limite basse de la bande grave (Hz).
    pub low_cut_hz: f32,
    /// Limite haute de la bande aiguë (Hz).
    pub high_cut_hz: f32,
    /// Seuil du noise gate (dBFS).
    pub noise_gate_db: f32,
}

impl Default for HapticSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            source: AudioSource::Loopback,
            mode: HapticMode::Hd,
            target: HapticTarget::Both,
            hd_gain: 1.5_f32,
            hd_bandwidth_hz: 1400.0_f32,
            controller_speaker: false,
            controller_speaker_volume: 70,
            global_gain: 1.0_f32,
            left_gain: 1.0_f32,
            right_gain: 1.0_f32,
            crossover_hz: 110.0_f32,
            low_cut_hz: 20.0_f32,
            high_cut_hz: 450.0_f32,
            noise_gate_db: -50.0_f32,
        }
    }
}

impl HapticSettings {
    /// Garantit 20 ≤ basse < coupure < haute ≤ 1000 et des gains positifs.
    pub fn sanitized(&self) -> Self {
        let mut s = self.clone();
        s.low_cut_hz = s.low_cut_hz.clamp(10.0_f32, 80.0_f32);
        s.high_cut_hz = s.high_cut_hz.clamp(200.0_f32, 1000.0_f32);
        s.crossover_hz = s.crossover_hz.clamp(s.low_cut_hz + 10.0_f32, s.high_cut_hz - 20.0_f32);
        s.global_gain = s.global_gain.clamp(0.0_f32, 8.0_f32);
        s.left_gain = s.left_gain.clamp(0.0_f32, 4.0_f32);
        s.right_gain = s.right_gain.clamp(0.0_f32, 4.0_f32);
        s.noise_gate_db = s.noise_gate_db.clamp(-90.0_f32, -10.0_f32);
        s.hd_gain = s.hd_gain.clamp(0.0_f32, 10.0_f32);
        s.controller_speaker_volume = s.controller_speaker_volume.min(100);
        s.hd_bandwidth_hz = s.hd_bandwidth_hz.clamp(200.0_f32, 1450.0_f32);
        s
    }
}

/// Overclock USB de la manette (pilote filtre hidusbf).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OverclockSettings {
    /// Fréquence d'interrogation demandée en USB (Hz) ; 0 = valeur d'origine de la manette.
    pub target_hz: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub haptics: HapticSettings,
    pub overclock: OverclockSettings,
    pub player_volume: f32,
    pub player_muted: bool,
    /// Fait aussi sortir le son du lecteur sur la manette.
    pub player_controller_speaker: bool,
    pub player_controller_speaker_volume: u8,
    pub deadzone_left: f32,
    pub deadzone_right: f32,
    pub show_values: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            haptics: HapticSettings::default(),
            overclock: OverclockSettings::default(),
            player_volume: 0.8_f32,
            player_muted: false,
            player_controller_speaker: false,
            player_controller_speaker_volume: 70,
            deadzone_left: 0.08_f32,
            deadzone_right: 0.08_f32,
            show_values: true,
        }
    }
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    exe_dir().join("config.json")
}

impl Settings {
    pub fn load() -> Self {
        match std::fs::read_to_string(config_path()) {
            Ok(text) => serde_json::from_str::<Settings>(&text).unwrap_or_default(),
            Err(_) => Settings::default(),
        }
    }

    /// Écriture atomique (fichier temporaire puis renommage).
    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("écriture de {} impossible : {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("remplacement de {} impossible : {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_without_overclock_loads() {
        let s: Settings = serde_json::from_str(r#"{ "player_volume": 0.5, "show_values": false }"#).unwrap();
        assert_eq!(s.overclock.target_hz, 0);
        assert_eq!(s.player_volume, 0.5_f32);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let oc: Settings = serde_json::from_str(r#"{ "overclock": { "target_hz": 1000 } }"#).unwrap();
        assert_eq!(oc.overclock.target_hz, 1000);
    }
}
