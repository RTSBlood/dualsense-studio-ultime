//! DSP du moteur haptique : séparation en deux bandes par biquads (RBJ) et suivi
//! d'enveloppe. Sans dépendance externe.
//!
//! - Bande grave (moteur gauche) : passe-haut Butterworth à `low_cut`, puis
//!   passe-bas Linkwitz-Riley 4ᵉ ordre à `crossover` (−24 dB/oct : les aigus ne
//!   « fuient » pas dans le moteur lourd).
//! - Bande aiguë (moteur droit) : passe-haut Linkwitz-Riley 4ᵉ ordre à `crossover`,
//!   puis passe-bas Butterworth 4ᵉ ordre à `high_cut`.

use std::f32::consts::{FRAC_1_SQRT_2, PI};

#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    LowPass,
    HighPass,
}

impl Biquad {
    pub fn set(&mut self, kind: FilterKind, freq: f32, q: f32, sample_rate: f32) {
        let nyquist_safe = sample_rate * 0.45_f32;
        let f0 = freq.clamp(1.0_f32, nyquist_safe);
        let w0 = 2.0_f32 * PI * f0 / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0_f32 * q);
        let a0 = 1.0_f32 + alpha;
        let (b0, b1, b2) = match kind {
            FilterKind::LowPass => ((1.0_f32 - cos) / 2.0_f32, 1.0_f32 - cos, (1.0_f32 - cos) / 2.0_f32),
            FilterKind::HighPass => ((1.0_f32 + cos) / 2.0_f32, -(1.0_f32 + cos), (1.0_f32 + cos) / 2.0_f32),
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = (-2.0_f32 * cos) / a0;
        self.a2 = (1.0_f32 - alpha) / a0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        // Forme directe II transposée.
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0_f32;
        self.z2 = 0.0_f32;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandConfig {
    pub low_cut: f32,
    pub crossover: f32,
    pub high_cut: f32,
}

/// Niveaux d'enveloppe (amplitude crête lissée, 0..≈1) pour un bloc de 10 ms.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BandLevels {
    pub low: f32,
    pub high: f32,
    pub input: f32,
}

pub struct CrossoverProcessor {
    sample_rate: f32,
    config: BandConfig,
    low_hp: Biquad,
    low_lp: [Biquad; 2],
    high_hp: [Biquad; 2],
    high_lp: [Biquad; 2],
    env_low: f32,
    env_high: f32,
    env_in: f32,
    attack: f32,
    release: f32,
    block_len: usize,
    block_pos: usize,
    block_peak_low: f32,
    block_peak_high: f32,
    block_peak_in: f32,
}

impl CrossoverProcessor {
    pub fn new(sample_rate: f32, config: BandConfig) -> Self {
        let mut p = Self {
            sample_rate,
            config,
            low_hp: Biquad::default(),
            low_lp: [Biquad::default(); 2],
            high_hp: [Biquad::default(); 2],
            high_lp: [Biquad::default(); 2],
            env_low: 0.0_f32,
            env_high: 0.0_f32,
            env_in: 0.0_f32,
            attack: 0.0_f32,
            release: 0.0_f32,
            block_len: 1,
            block_pos: 0,
            block_peak_low: 0.0_f32,
            block_peak_high: 0.0_f32,
            block_peak_in: 0.0_f32,
        };
        p.reconfigure(sample_rate, config);
        p
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn config(&self) -> BandConfig {
        self.config
    }

    pub fn reconfigure(&mut self, sample_rate: f32, config: BandConfig) {
        let rate_changed = (sample_rate - self.sample_rate).abs() > 0.5_f32;
        self.sample_rate = sample_rate;
        self.config = config;
        let fs = sample_rate;
        // Butterworth (Q = 1/√2) ; deux en cascade = Linkwitz-Riley 4ᵉ ordre.
        let q = FRAC_1_SQRT_2;
        self.low_hp.set(FilterKind::HighPass, config.low_cut, q, fs);
        for f in &mut self.low_lp {
            f.set(FilterKind::LowPass, config.crossover, q, fs);
        }
        for f in &mut self.high_hp {
            f.set(FilterKind::HighPass, config.crossover, q, fs);
        }
        // Butterworth 4ᵉ ordre : Q = 0.5412 et 1.3066.
        self.high_lp[0].set(FilterKind::LowPass, config.high_cut, 0.541_196_1_f32, fs);
        self.high_lp[1].set(FilterKind::LowPass, config.high_cut, 1.306_563_f32, fs);
        // Enveloppe : attaque 5 ms, relâchement 80 ms.
        self.attack = 1.0_f32 - (-1.0_f32 / (0.005_f32 * fs)).exp();
        self.release = 1.0_f32 - (-1.0_f32 / (0.080_f32 * fs)).exp();
        self.block_len = ((fs / 100.0_f32) as usize).max(1);
        if rate_changed {
            self.low_hp.reset();
            for f in self.low_lp.iter_mut().chain(self.high_hp.iter_mut()).chain(self.high_lp.iter_mut()) {
                f.reset();
            }
            self.block_pos = 0;
        }
    }

    #[inline]
    fn follow(env: f32, x: f32, attack: f32, release: f32) -> f32 {
        let a = x.abs();
        let k = if a > env { attack } else { release };
        env + (a - env) * k
    }

    /// Traite des échantillons mono ; pousse un `BandLevels` toutes les 10 ms.
    pub fn process(&mut self, mono: &[f32], out: &mut Vec<BandLevels>) {
        for &x in mono {
            let x = if x.is_finite() { x } else { 0.0_f32 };
            let mut low = self.low_hp.process(x);
            for f in &mut self.low_lp {
                low = f.process(low);
            }
            let mut high = x;
            for f in &mut self.high_hp {
                high = f.process(high);
            }
            for f in &mut self.high_lp {
                high = f.process(high);
            }
            self.env_low = Self::follow(self.env_low, low, self.attack, self.release);
            self.env_high = Self::follow(self.env_high, high, self.attack, self.release);
            self.env_in = Self::follow(self.env_in, x, self.attack, self.release);
            self.block_peak_low = self.block_peak_low.max(self.env_low);
            self.block_peak_high = self.block_peak_high.max(self.env_high);
            self.block_peak_in = self.block_peak_in.max(self.env_in);
            self.block_pos += 1;
            if self.block_pos >= self.block_len {
                out.push(BandLevels { low: self.block_peak_low, high: self.block_peak_high, input: self.block_peak_in });
                self.block_pos = 0;
                self.block_peak_low = 0.0_f32;
                self.block_peak_high = 0.0_f32;
                self.block_peak_in = 0.0_f32;
            }
        }
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0_f32)
}

/// Gate + gain + légère compression (exposant 0,7) → intensité moteur 0..=1.
pub fn level_to_motor(level: f32, gate_lin: f32, gain: f32) -> f32 {
    if level <= gate_lin {
        return 0.0_f32;
    }
    // Suppression du seuil pour éviter un « saut » à l'ouverture du gate.
    let above = (level - gate_lin) / (1.0_f32 - gate_lin).max(1e-6_f32);
    // Facteur de base 2,5 : un signal filtré typique reste bien en dessous de 1.
    (above * gain * 2.5_f32).clamp(0.0_f32, 1.0_f32).powf(0.7_f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, fs: f32, secs: f32) -> Vec<f32> {
        let n = (fs * secs) as usize;
        (0..n).map(|i| (2.0_f32 * PI * freq * i as f32 / fs).sin() * 0.8_f32).collect()
    }

    fn steady(freq: f32) -> BandLevels {
        let fs = 48_000.0_f32;
        let mut p = CrossoverProcessor::new(fs, BandConfig { low_cut: 20.0, crossover: 110.0, high_cut: 450.0 });
        let mut out = Vec::new();
        p.process(&tone(freq, fs, 1.0), &mut out);
        *out.last().unwrap()
    }

    #[test]
    fn bass_goes_left_only() {
        let l = steady(50.0);
        assert!(l.low > 0.5, "low {}", l.low);
        assert!(l.high < 0.12, "high {}", l.high);
    }

    #[test]
    fn mids_go_right_only() {
        let l = steady(300.0);
        assert!(l.high > 0.4, "high {}", l.high);
        assert!(l.low < 0.03, "low {}", l.low);
    }

    #[test]
    fn treble_rejected() {
        let l = steady(4000.0);
        assert!(l.high < 0.02 && l.low < 0.001, "{l:?}");
    }

    #[test]
    fn gate() {
        assert_eq!(level_to_motor(0.001, db_to_linear(-50.0), 1.0), 0.0);
        assert!(level_to_motor(0.3, db_to_linear(-50.0), 1.0) > 0.5);
    }
}
