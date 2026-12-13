//! Haptique « HD » : le signal audio lui-même pilote les deux actionneurs à bobine
//! mobile, comme `extractHapticFrames` du projet d'origine (rééchantillonnage
//! stéréo, gain, conversion int8). Sans dépendance externe.

use super::dsp::{Biquad, FilterKind};

/// Routage vers les actionneurs (« Les deux moteurs / Moteur gauche / Moteur droit »).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routing {
    /// Voie gauche → actionneur gauche, voie droite → actionneur droit.
    Both,
    /// Mixage mono vers l'actionneur gauche seul.
    Left,
    /// Mixage mono vers l'actionneur droit seul.
    Right,
}

/// Rééchantillonneur stéréo avec filtre anti-repliement (Butterworth 4ᵉ ordre),
/// interpolation linéaire et gain.
pub struct StereoResampler {
    src_rate: f32,
    dst_rate: f32,
    cutoff: f32,
    lp: [[Biquad; 2]; 2],
    step: f64,
    pos: f64,
    prev: [f32; 2],
    cur: [f32; 2],
    primed: bool,
}

impl StereoResampler {
    /// `cutoff` : bande passante utile (Hz), plafonnée à 0,45 × `dst_rate`.
    pub fn new(src_rate: f32, dst_rate: f32, cutoff: f32) -> Self {
        let mut r = Self {
            src_rate: 0.0_f32,
            dst_rate,
            cutoff,
            lp: [[Biquad::default(); 2]; 2],
            step: 1.0_f64,
            pos: 0.0_f64,
            prev: [0.0_f32; 2],
            cur: [0.0_f32; 2],
            primed: false,
        };
        r.set_rates(src_rate, dst_rate);
        r
    }

    pub fn rates(&self) -> (f32, f32) {
        (self.src_rate, self.dst_rate)
    }

    pub fn set_rates(&mut self, src_rate: f32, dst_rate: f32) {
        self.src_rate = src_rate.max(1.0_f32);
        self.dst_rate = dst_rate.max(1.0_f32);
        let fc = self.cutoff.min(0.45_f32 * self.dst_rate).min(0.45_f32 * self.src_rate);
        for ch in &mut self.lp {
            ch[0].set(FilterKind::LowPass, fc, 0.541_196_1_f32, self.src_rate);
            ch[1].set(FilterKind::LowPass, fc, 1.306_563_f32, self.src_rate);
        }
        self.step = self.src_rate as f64 / self.dst_rate as f64;
    }

    /// Entrée entrelacée (`channels` voies) → paires stéréo au débit cible.
    pub fn process(&mut self, input: &[f32], channels: usize, routing: Routing, gain: f32, out: &mut Vec<[f32; 2]>) {
        let ch = channels.max(1);
        for frame in input.chunks_exact(ch) {
            let (l, r) = if ch == 1 { (frame[0], frame[0]) } else { (frame[0], frame[1]) };
            let (l, r) = match routing {
                Routing::Both => (l, r),
                Routing::Left => (0.5_f32 * (l + r), 0.0_f32),
                Routing::Right => (0.0_f32, 0.5_f32 * (l + r)),
            };
            let mut s = [l, r];
            for (k, v) in s.iter_mut().enumerate() {
                let x = if v.is_finite() { *v } else { 0.0_f32 };
                let y = self.lp[k][0].process(x);
                *v = self.lp[k][1].process(y);
            }
            if !self.primed {
                self.prev = s;
                self.cur = s;
                self.primed = true;
                continue;
            }
            self.prev = self.cur;
            self.cur = s;
            // Émet tous les échantillons de sortie situés entre prev et cur.
            while self.pos < 1.0_f64 {
                let t = self.pos as f32;
                out.push([
                    ((self.prev[0] + (self.cur[0] - self.prev[0]) * t) * gain).clamp(-1.0_f32, 1.0_f32),
                    ((self.prev[1] + (self.cur[1] - self.prev[1]) * t) * gain).clamp(-1.0_f32, 1.0_f32),
                ]);
                self.pos += self.step;
            }
            self.pos -= 1.0_f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_conversion_and_routing() {
        let fs = 48_000.0_f32;
        let n = 48_000usize;
        let input: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (2.0_f32 * std::f32::consts::PI * 200.0_f32 * i as f32 / fs).sin() * 0.5_f32;
                [v, 0.0_f32]
            })
            .collect();
        let mut r = StereoResampler::new(fs, 3000.0_f32, 1400.0_f32);
        let mut out = Vec::new();
        r.process(&input, 2, Routing::Both, 2.0_f32, &mut out);
        assert!((out.len() as i64 - 3000).abs() <= 2, "{}", out.len());
        let peak_l = out[1500..].iter().map(|s| s[0].abs()).fold(0.0_f32, f32::max);
        let peak_r = out[1500..].iter().map(|s| s[1].abs()).fold(0.0_f32, f32::max);
        assert!(peak_l > 0.9 && peak_r < 1e-6, "{peak_l} {peak_r}");

        let mut out2 = Vec::new();
        let mut r2 = StereoResampler::new(fs, 3000.0_f32, 1400.0_f32);
        r2.process(&input, 2, Routing::Right, 1.0_f32, &mut out2);
        assert!(out2[1500..].iter().all(|s| s[0] == 0.0));
        assert!(out2[1500..].iter().map(|s| s[1].abs()).fold(0.0_f32, f32::max) > 0.2);
    }

    #[test]
    fn treble_filtered_before_decimation() {
        let fs = 48_000.0_f32;
        let input: Vec<f32> = (0..48_000)
            .map(|i| (2.0_f32 * std::f32::consts::PI * 6000.0_f32 * i as f32 / fs).sin())
            .collect();
        let mut r = StereoResampler::new(fs, 3000.0_f32, 1400.0_f32);
        let mut out = Vec::new();
        r.process(&input, 1, Routing::Both, 1.0_f32, &mut out);
        let peak = out[1000..].iter().map(|s| s[0].abs()).fold(0.0_f32, f32::max);
        assert!(peak < 0.02, "{peak}");
    }
}
