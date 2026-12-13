//! Thread DSP haptique : reçoit le PCM (loopback WASAPI ou lecteur intégré),
//! pilote les actionneurs (mode HD ou vibration classique), génère les signaux de
//! test et alimente le haut-parleur de la manette.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};

use super::dsp::{db_to_linear, level_to_motor, BandConfig, BandLevels, CrossoverProcessor};
use super::bt_speaker::BtSpeakerEncoder;
use super::haptic_pcm::{Routing, StereoResampler};
use super::AudioChunk;
use super::usb_haptics::UsbHaptics;
use crate::config::{AudioSource, HapticMode, HapticSettings, HapticTarget};
use crate::hid::protocol::{float_to_i8_byte, BT_AUDIO_RATE, HAPTIC_FRAME_BYTES, HAPTIC_RATE, HAPTIC_SAMPLES_PER_FRAME};
use crate::media::ffmpeg::FfmpegTools;
use crate::hid::worker::{CONN_BT, CONN_USB};
use crate::hid::worker::HidShared;

#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

pub struct HapticShared {
    pub settings: Mutex<HapticSettings>,
    /// Intensités moteur publiées (0..1) pour les vu-mètres.
    pub meter_left: AtomicF32,
    pub meter_right: AtomicF32,
    pub meter_input: AtomicF32,
    /// Mise à jour par le thread loopback (IAudioEndpointVolume::GetMute).
    pub windows_muted: AtomicBool,
    pub loopback_running: AtomicBool,
    pub loopback_status: Mutex<String>,
    /// Le thread loopback ne transmet ses échantillons que si ce drapeau est vrai.
    pub forward_loopback: AtomicBool,
    /// Le lecteur intégré ne copie son PCM que si ce drapeau est vrai.
    pub forward_player: AtomicBool,
    /// Horodatage du dernier bloc audio reçu depuis la source active.
    pub last_audio: Mutex<Option<Instant>>,
    /// État du chemin haptique HD (Bluetooth 0x36 ou sortie audio USB).
    pub hd_status: Mutex<String>,
    /// État du son vers la manette.
    pub speaker_status: Mutex<String>,
    /// Son du lecteur vers la manette (réglage de l'onglet Lecteur) et son volume en %.
    pub player_speaker: AtomicBool,
    pub player_speaker_volume: AtomicU8,
    /// Signal de test des actionneurs (non persistant).
    pub test: Mutex<HapticTest>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestWaveform {
    Sine,
    Square,
    Pulses,
    Sweep,
    Heartbeat,
}

impl TestWaveform {
    pub const ALL: [TestWaveform; 5] = [Self::Sine, Self::Square, Self::Pulses, Self::Sweep, Self::Heartbeat];

    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Sine => "Sinus",
            Self::Square => "Carré",
            Self::Pulses => "Impulsions (50 ms / 250 ms)",
            Self::Sweep => "Balayage 20 → 1000 Hz (4 s)",
            Self::Heartbeat => "Battement de cœur",
        }
    }

    pub fn uses_frequency(self) -> bool {
        !matches!(self, Self::Sweep)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HapticTest {
    pub active: bool,
    pub waveform: TestWaveform,
    pub frequency: f32,
    pub amplitude: f32,
    pub target: HapticTarget,
    /// Alterne gauche/droite toutes les 500 ms.
    pub alternate: bool,
}

impl Default for HapticTest {
    fn default() -> Self {
        Self {
            active: false,
            waveform: TestWaveform::Sine,
            frequency: 160.0_f32,
            amplitude: 0.6_f32,
            target: HapticTarget::Both,
            alternate: false,
        }
    }
}

/// Générateur des signaux de test (48 kHz stéréo).
struct TestGenerator {
    phase: f64,
    t: f64,
}

const TEST_RATE: f64 = 48_000.0_f64;

impl TestGenerator {
    fn new() -> Self {
        Self { phase: 0.0_f64, t: 0.0_f64 }
    }

    fn fill(&mut self, cfg: &HapticTest, frames: usize, out: &mut Vec<f32>) {
        use std::f64::consts::{PI, TAU};
        for _ in 0..frames {
            let (freq, gate) = match cfg.waveform {
                TestWaveform::Sweep => {
                    let u = (self.t % 4.0_f64) / 4.0_f64;
                    (20.0_f64 * 50.0_f64.powf(u), 1.0_f64)
                }
                TestWaveform::Pulses => {
                    (cfg.frequency as f64, if self.t % 0.25_f64 < 0.05_f64 { 1.0_f64 } else { 0.0_f64 })
                }
                TestWaveform::Heartbeat => {
                    let m = self.t % 1.0_f64;
                    let g = if m < 0.08_f64 {
                        1.0_f64
                    } else if (0.2_f64..0.26_f64).contains(&m) {
                        0.7_f64
                    } else {
                        0.0_f64
                    };
                    (cfg.frequency as f64, g)
                }
                _ => (cfg.frequency as f64, 1.0_f64),
            };
            self.phase = (self.phase + TAU * freq / TEST_RATE) % TAU;
            let wave = match cfg.waveform {
                TestWaveform::Square => {
                    if self.phase < PI {
                        1.0_f64
                    } else {
                        -1.0_f64
                    }
                }
                _ => self.phase.sin(),
            };
            let v = (wave * gate * cfg.amplitude as f64) as f32;
            let target = if cfg.alternate {
                if (self.t % 1.0_f64) < 0.5_f64 {
                    HapticTarget::Left
                } else {
                    HapticTarget::Right
                }
            } else {
                cfg.target
            };
            let (l, r) = match target {
                HapticTarget::Both => (v, v),
                HapticTarget::Left => (v, 0.0_f32),
                HapticTarget::Right => (0.0_f32, v),
            };
            out.push(l);
            out.push(r);
            self.t += 1.0_f64 / TEST_RATE;
        }
    }
}



impl HapticShared {
    pub fn new(settings: HapticSettings) -> Self {
        Self {
            settings: Mutex::new(settings),
            meter_left: AtomicF32::new(0.0_f32),
            meter_right: AtomicF32::new(0.0_f32),
            meter_input: AtomicF32::new(0.0_f32),
            windows_muted: AtomicBool::new(false),
            loopback_running: AtomicBool::new(false),
            loopback_status: Mutex::new("Démarrage de la capture WASAPI…".to_owned()),
            forward_loopback: AtomicBool::new(false),
            forward_player: AtomicBool::new(false),
            last_audio: Mutex::new(None),
            hd_status: Mutex::new(String::new()),
            speaker_status: Mutex::new(String::new()),
            player_speaker: AtomicBool::new(false),
            player_speaker_volume: AtomicU8::new(70),
            test: Mutex::new(HapticTest::default()),
        }
    }

    pub fn update_settings(&self, s: &HapticSettings) {
        let s = s.sanitized();
        if let Ok(mut cur) = self.settings.lock() {
            *cur = s;
        }
        self.refresh_forwarding();
    }

    /// Son du lecteur vers la manette (indépendant du moteur haptique).
    pub fn set_player_speaker(&self, on: bool, volume: u8) {
        self.player_speaker.store(on, Ordering::Relaxed);
        self.player_speaker_volume.store(volume.min(100), Ordering::Relaxed);
        self.refresh_forwarding();
    }

    fn refresh_forwarding(&self) {
        let s = self.settings.lock().map(|s| s.clone()).unwrap_or_default();
        let wants_source = s.enabled || s.controller_speaker;
        self.forward_loopback.store(wants_source && s.source == AudioSource::Loopback, Ordering::Relaxed);
        self.forward_player.store(
            (wants_source && s.source == AudioSource::Player) || self.player_speaker.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
    }

    pub fn set_test(&self, t: HapticTest) {
        if let Ok(mut cur) = self.test.lock() {
            *cur = t;
        }
    }

    pub fn loopback_status(&self) -> String {
        self.loopback_status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn has_recent_audio(&self) -> bool {
        self.last_audio
            .lock()
            .ok()
            .and_then(|t| *t)
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
    }
}

pub struct HapticEngine {
    pub shared: Arc<HapticShared>,
    pub audio_tx: Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl HapticEngine {
    pub fn spawn(settings: HapticSettings, hid: Arc<HidShared>) -> Self {
        let shared = Arc::new(HapticShared::new(settings.clone()));
        shared.update_settings(&settings);
        let (audio_tx, audio_rx) = bounded::<AudioChunk>(64);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();

        {
            let shared = shared.clone();
            let stop = stop.clone();
            if let Ok(h) = std::thread::Builder::new()
                .name("haptic-dsp".into())
                .spawn(move || run_dsp(shared, hid, audio_rx, stop))
            {
                threads.push(h);
            }
        }
        if let Some(h) = super::loopback::spawn(audio_tx.clone(), shared.clone(), stop.clone()) {
            threads.push(h);
        }

        Self { shared, audio_tx, stop, threads }
    }
}

impl Drop for HapticEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Sorties vers la manette : actionneurs (HD) et haut-parleur.
struct DevicePaths {
    bt: Option<StereoResampler>,
    bt_pending: Vec<[f32; 2]>,
    usb: Option<UsbHaptics>,
    usb_resampler: Option<StereoResampler>,
    usb_retry_at: Option<Instant>,
    spk_bt: Option<StereoResampler>,
    spk_usb: Option<StereoResampler>,
    encoder: Option<BtSpeakerEncoder>,
    encoder_retry_at: Option<Instant>,
    scratch: Vec<[f32; 2]>,
}

fn set_status(m: &Mutex<String>, s: impl Into<String>) {
    if let Ok(mut st) = m.lock() {
        *st = s.into();
    }
}

impl DevicePaths {
    fn new() -> Self {
        Self {
            bt: None,
            bt_pending: Vec::with_capacity(256),
            usb: None,
            usb_resampler: None,
            usb_retry_at: None,
            spk_bt: None,
            spk_usb: None,
            encoder: None,
            encoder_retry_at: None,
            scratch: Vec::with_capacity(4096),
        }
    }

    fn reset_bt_haptics(&mut self, hid: &HidShared) {
        self.bt = None;
        self.bt_pending.clear();
        if let Ok(mut q) = hid.hd_queue.lock() {
            q.clear();
        }
    }

    fn stop_speaker(&mut self, hid: &HidShared) {
        self.encoder = None;
        self.spk_bt = None;
        self.spk_usb = None;
        if let Ok(mut q) = hid.opus_queue.lock() {
            q.clear();
        }
    }

    /// Ouvre la sortie audio USB de la manette si besoin (avec nouvelle tentative toutes les 5 s).
    fn ensure_usb(&mut self, status: &Mutex<String>) {
        if self.usb.is_none() && self.usb_retry_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            match UsbHaptics::start() {
                Ok(u) => {
                    set_status(status, format!("USB : sortie audio 4 voies « {} »", u.device_name));
                    self.usb_resampler = None;
                    self.spk_usb = None;
                    self.usb = Some(u);
                }
                Err(e) => {
                    self.usb_retry_at = Some(Instant::now());
                    set_status(status, format!("USB : {e}"));
                }
            }
        }
    }

    fn haptics(&mut self, chunk: &AudioChunk, target: HapticTarget, gain: f32, bandwidth: f32, hid: &HidShared, shared: &HapticShared) {
        let routing = match target {
            HapticTarget::Both => Routing::Both,
            HapticTarget::Left => Routing::Left,
            HapticTarget::Right => Routing::Right,
        };
        let ch = chunk.channels as usize;
        let src = chunk.sample_rate as f32;
        let input_peak = chunk.samples.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        shared.meter_input.store(input_peak.min(1.0_f32));
        self.scratch.clear();

        match hid.connection.load(Ordering::Relaxed) {
            CONN_BT => {
                let r = self.bt.get_or_insert_with(|| StereoResampler::new(src, HAPTIC_RATE as f32, bandwidth));
                if (r.rates().0 - src).abs() > 0.5_f32 {
                    r.set_rates(src, HAPTIC_RATE as f32);
                }
                r.process(&chunk.samples, ch, routing, gain, &mut self.scratch);
                self.bt_pending.extend_from_slice(&self.scratch);
                let n = HAPTIC_SAMPLES_PER_FRAME;
                let full = self.bt_pending.len() / n;
                if full > 0 {
                    if let Ok(mut q) = hid.hd_queue.lock() {
                        for k in 0..full {
                            let mut frame = [0u8; HAPTIC_FRAME_BYTES];
                            for (j, smp) in self.bt_pending[k * n..(k + 1) * n].iter().enumerate() {
                                frame[j * 2] = float_to_i8_byte(smp[0]);
                                frame[j * 2 + 1] = float_to_i8_byte(smp[1]);
                            }
                            q.push_back(frame);
                        }
                        // Latence bornée : au-delà de ~85 ms on ne garde que les ~43 ms les plus récentes.
                        if q.len() > 8 {
                            let excess = q.len() - 4;
                            q.drain(..excess);
                        }
                    }
                    self.bt_pending.drain(..full * n);
                }
                set_status(&shared.hd_status, "Bluetooth : flux haptique PCM 3 kHz (rapports 0x36)");
            }
            CONN_USB => {
                self.reset_bt_haptics(hid);
                self.ensure_usb(&shared.hd_status);
                if let Some(u) = &self.usb {
                    let dst = u.sample_rate as f32;
                    let r = self.usb_resampler.get_or_insert_with(|| StereoResampler::new(src, dst, bandwidth));
                    if (r.rates().0 - src).abs() > 0.5_f32 {
                        r.set_rates(src, dst);
                    }
                    r.process(&chunk.samples, ch, routing, gain, &mut self.scratch);
                    u.push(&self.scratch);
                }
            }
            _ => self.reset_bt_haptics(hid),
        }

        let (pl, pr) = self.scratch.iter().fold((0.0_f32, 0.0_f32), |(a, b), v| (a.max(v[0].abs()), b.max(v[1].abs())));
        shared.meter_left.store(pl);
        shared.meter_right.store(pr);
    }

    fn speaker(&mut self, chunk: &AudioChunk, gain: f32, hid: &Arc<HidShared>, shared: &HapticShared) {
        let ch = chunk.channels as usize;
        let src = chunk.sample_rate as f32;
        self.scratch.clear();
        match hid.connection.load(Ordering::Relaxed) {
            CONN_BT => {
                if self.encoder.is_none() && self.encoder_retry_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                    match FfmpegTools::scan().ffmpeg {
                        Some(ffmpeg) => match BtSpeakerEncoder::start(&ffmpeg, hid.clone()) {
                            Ok(e) => {
                                self.encoder = Some(e);
                                set_status(&shared.speaker_status, "Bluetooth : son encodé en Opus par ffmpeg.exe (rapports 0x36)");
                            }
                            Err(e) => {
                                self.encoder_retry_at = Some(Instant::now());
                                set_status(&shared.speaker_status, format!("Bluetooth : {e}"));
                            }
                        },
                        None => {
                            self.encoder_retry_at = Some(Instant::now());
                            set_status(
                                &shared.speaker_status,
                                "Bluetooth : ffmpeg.exe est nécessaire à côté de l'exécutable pour encoder le son de la manette",
                            );
                        }
                    }
                }
                if self.encoder.is_some() {
                    let r = self.spk_bt.get_or_insert_with(|| StereoResampler::new(src, BT_AUDIO_RATE as f32, 20_000.0_f32));
                    if (r.rates().0 - src).abs() > 0.5_f32 {
                        r.set_rates(src, BT_AUDIO_RATE as f32);
                    }
                    r.process(&chunk.samples, ch, Routing::Both, gain, &mut self.scratch);
                    let ok = self.encoder.as_mut().is_some_and(|e| e.push(&self.scratch));
                    if !ok {
                        self.encoder = None;
                        self.encoder_retry_at = Some(Instant::now());
                        set_status(&shared.speaker_status, "Bluetooth : l'encodeur ffmpeg s'est arrêté, nouvelle tentative…");
                    }
                }
            }
            CONN_USB => {
                self.encoder = None;
                self.ensure_usb(&shared.speaker_status);
                if let Some(u) = &self.usb {
                    let dst = u.sample_rate as f32;
                    let r = self.spk_usb.get_or_insert_with(|| StereoResampler::new(src, dst, 20_000.0_f32));
                    if (r.rates().0 - src).abs() > 0.5_f32 {
                        r.set_rates(src, dst);
                    }
                    // Le haut-parleur (mono) ne reçoit que la voie droite : mixage mono ; casque : stéréo.
                    let routing = if hid.headphone.load(Ordering::Relaxed) { Routing::Both } else { Routing::Right };
                    r.process(&chunk.samples, ch, routing, gain, &mut self.scratch);
                    u.push_speaker(&self.scratch);
                    set_status(&shared.speaker_status, format!("USB : son sur les voies 1-2 de « {} »", u.device_name));
                }
            }
            _ => self.stop_speaker(hid),
        }
    }
}

fn run_dsp(shared: Arc<HapticShared>, hid: Arc<HidShared>, rx: Receiver<AudioChunk>, stop: Arc<AtomicBool>) {
    let mut proc: Option<CrossoverProcessor> = None;
    let mut dev = DevicePaths::new();
    let mut last_bandwidth = 0.0_f32;
    let mut mono: Vec<f32> = Vec::with_capacity(4096);
    let mut levels: Vec<BandLevels> = Vec::with_capacity(16);
    let mut last_data = Instant::now();
    let mut generator = TestGenerator::new();
    let mut test_clock: Option<(Instant, u64)> = None;
    let mut test_buf: Vec<f32> = Vec::with_capacity(2048);

    let zero = |shared: &HapticShared, hid: &HidShared| {
        hid.haptic_left.store(0, Ordering::Relaxed);
        hid.haptic_right.store(0, Ordering::Relaxed);
        shared.meter_left.store(0.0_f32);
        shared.meter_right.store(0.0_f32);
        shared.meter_input.store(0.0_f32);
    };

    while !stop.load(Ordering::SeqCst) {
        let settings = shared.settings.lock().map(|s| s.clone()).unwrap_or_default();
        let test = shared.test.lock().map(|t| *t).unwrap_or_default();
        let manual = hid.manual_override.load(Ordering::Relaxed);
        let connected = hid.connection.load(Ordering::Relaxed) != 0;
        // Manette absente, en Bluetooth ou libérée (réglage de la fréquence d'interrogation) :
        // la sortie audio USB est rendue, puis rouverte à la reconnexion en USB.
        if hid.connection.load(Ordering::Relaxed) != CONN_USB && dev.usb.is_some() {
            dev.usb = None;
            dev.usb_resampler = None;
            dev.spk_usb = None;
        }

        let hd_mode = ((settings.enabled && settings.mode == HapticMode::Hd) || test.active) && !manual;
        hid.haptic_active.store(settings.enabled && settings.mode == HapticMode::Rumble && !test.active, Ordering::Relaxed);
        hid.hd_active.store(hd_mode, Ordering::Relaxed);

        let player_speaker = shared.player_speaker.load(Ordering::Relaxed);
        let speaker_needed = (settings.controller_speaker || player_speaker) && connected;
        hid.speaker_active.store(speaker_needed, Ordering::Relaxed);
        hid.speaker_volume.store(100, Ordering::Relaxed);

        if !hd_mode {
            dev.reset_bt_haptics(&hid);
        }
        if !speaker_needed {
            dev.stop_speaker(&hid);
            set_status(&shared.speaker_status, "");
        }
        if !hd_mode && !speaker_needed {
            dev.usb = None;
        }
        if (settings.hd_bandwidth_hz - last_bandwidth).abs() > 0.5_f32 {
            last_bandwidth = settings.hd_bandwidth_hz;
            dev.bt = None;
            dev.usb_resampler = None;
        }

        let timeout = if test.active || speaker_needed { 5 } else { 30 };
        match rx.recv_timeout(Duration::from_millis(timeout)) {
            Ok(chunk) if chunk.channels > 0 => {
                // Son vers la manette (indépendant du moteur haptique).
                let spk_gain = if chunk.source == AudioSource::Player && player_speaker {
                    Some(shared.player_speaker_volume.load(Ordering::Relaxed) as f32 / 100.0_f32)
                } else if chunk.source == settings.source && settings.controller_speaker {
                    Some(settings.controller_speaker_volume as f32 / 100.0_f32)
                } else {
                    None
                };
                if let (Some(g), true) = (spk_gain, speaker_needed) {
                    dev.speaker(&chunk, g, &hid, &shared);
                }

                if settings.enabled && chunk.source == settings.source && !test.active {
                    last_data = Instant::now();
                    if let Ok(mut t) = shared.last_audio.lock() {
                        *t = Some(last_data);
                    }
                    if hd_mode {
                        dev.haptics(&chunk, settings.target, settings.hd_gain, settings.hd_bandwidth_hz, &hid, &shared);
                    } else if settings.mode == HapticMode::Rumble {
                        let band = BandConfig {
                            low_cut: settings.low_cut_hz,
                            crossover: settings.crossover_hz,
                            high_cut: settings.high_cut_hz,
                        };
                        let rate = chunk.sample_rate as f32;
                        let p = proc.get_or_insert_with(|| CrossoverProcessor::new(rate, band));
                        if (p.sample_rate() - rate).abs() > 0.5_f32 || p.config() != band {
                            p.reconfigure(rate, band);
                        }

                        let ch = chunk.channels as usize;
                        mono.clear();
                        mono.extend(chunk.samples.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
                        levels.clear();
                        p.process(&mono, &mut levels);

                        if let Some(l) = levels.last() {
                            let gate = db_to_linear(settings.noise_gate_db);
                            let left = level_to_motor(l.low, gate, settings.global_gain * settings.left_gain);
                            let right = level_to_motor(l.high, gate, settings.global_gain * settings.right_gain);
                            hid.haptic_left.store((left * 255.0_f32).round() as u8, Ordering::Relaxed);
                            hid.haptic_right.store((right * 255.0_f32).round() as u8, Ordering::Relaxed);
                            shared.meter_left.store(left);
                            shared.meter_right.store(right);
                            shared.meter_input.store(l.input.min(1.0_f32));
                        }
                    }
                }
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        // Signal de test : blocs de 10 ms cadencés sur l'horloge murale.
        if test.active && hd_mode {
            let (start, done) = *test_clock.get_or_insert((Instant::now(), 0));
            let due = (start.elapsed().as_secs_f64() * TEST_RATE) as u64;
            let mut done = done.max(due.saturating_sub(4_800));
            while done + 480 <= due {
                test_buf.clear();
                generator.fill(&test, 480, &mut test_buf);
                let chunk = AudioChunk {
                    samples: std::mem::take(&mut test_buf),
                    channels: 2,
                    sample_rate: TEST_RATE as u32,
                    source: settings.source,
                };
                dev.haptics(&chunk, HapticTarget::Both, 1.0_f32, 1450.0_f32, &hid, &shared);
                test_buf = chunk.samples;
                done += 480;
            }
            test_clock = Some((start, done));
            last_data = Instant::now();
        } else {
            test_clock = None;
        }

        // Silence de la source (pause, coupure, changement de source) : moteurs à zéro.
        if last_data.elapsed() > Duration::from_millis(120) {
            zero(&shared, &hid);
        }
    }
    zero(&shared, &hid);
    hid.haptic_active.store(false, Ordering::Relaxed);
    hid.hd_active.store(false, Ordering::Relaxed);
    hid.speaker_active.store(false, Ordering::Relaxed);
}
