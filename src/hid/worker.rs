//! Thread HID : détection à chaud, lecture des rapports, écriture des sorties.
//! L'UI ne touche jamais `hidapi` : elle lit un instantané partagé et envoie des commandes.

use std::ffi::CString;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use hidapi::{BusType, HidApi, HidDevice};

use super::protocol::*;

#[derive(Clone, Debug)]
pub enum HidCommand {
    MicLed(u8),
    Lightbar([u8; 3]),
    PlayerLeds(u8),
    PlayerBrightness(u8),
    ManualRumble { left: u8, right: u8 },
    Triggers { left: TriggerEffect, right: TriggerEffect },
}

#[derive(Clone, Debug)]
pub struct DeviceSnapshot {
    pub name: String,
    pub kind: ControllerKind,
    pub connection: ConnectionType,
    pub firmware: Option<FirmwareInfo>,
}

#[derive(Clone, Debug)]
pub struct ControllerSnapshot {
    pub device: DeviceSnapshot,
    pub input: Option<InputState>,
    pub report_hz: f32,
    /// Rapports dont l'horodatage IMU a changé, par seconde : cadence des données réellement nouvelles.
    pub fresh_hz: f32,
    pub reports_total: u64,
    /// Rapports Bluetooth simplifiés reçus (manette pas encore en mode complet).
    pub bt_simple_mode: bool,
}

pub struct HidShared {
    pub snapshot: Mutex<Option<ControllerSnapshot>>,
    pub status: Mutex<String>,
    /// Valeurs écrites par le moteur haptique audio (0..255).
    pub haptic_left: AtomicU8,
    pub haptic_right: AtomicU8,
    /// Quand vrai, le moteur haptique pilote les moteurs (les curseurs manuels sont ignorés).
    pub haptic_active: AtomicBool,
    /// Mode haptique HD actif : flux PCM vers les actionneurs (rapport 0x36 en Bluetooth).
    pub hd_active: AtomicBool,
    /// Trames haptiques Bluetooth de 64 octets (32 échantillons int8 × 2 voies, 3 kHz).
    pub hd_queue: Mutex<VecDeque<[u8; HAPTIC_FRAME_BYTES]>>,
    /// Son vers le haut-parleur (ou le casque) de la manette.
    pub speaker_active: AtomicBool,
    /// Volume du haut-parleur de la manette, 0..=100 %.
    pub speaker_volume: AtomicU8,
    /// Trames Opus de 200 octets à envoyer en Bluetooth (sinon silence).
    pub opus_queue: Mutex<VecDeque<[u8; OPUS_FRAME_BYTES]>>,
    /// Vrai quand un test manuel de vibration classique est en cours (prioritaire).
    pub manual_override: AtomicBool,
    /// 0 = aucune manette, 1 = USB, 2 = Bluetooth.
    pub connection: AtomicU8,
    /// Demande de libération de la manette (réglage de la fréquence d'interrogation) :
    /// le thread la ferme et ne la rouvre qu'une fois le drapeau retombé.
    pub release: AtomicBool,
    /// Casque branché sur la manette (dernier rapport d'entrée).
    pub headphone: AtomicBool,
}

pub const CONN_NONE: u8 = 0;
pub const CONN_USB: u8 = 1;
pub const CONN_BT: u8 = 2;

fn conn_code(c: ConnectionType) -> u8 {
    match c {
        ConnectionType::Usb => CONN_USB,
        ConnectionType::Bluetooth => CONN_BT,
    }
}

impl HidShared {
    fn set_status(&self, s: impl Into<String>) {
        if let Ok(mut st) = self.status.lock() {
            *st = s.into();
        }
    }
}

pub struct HidHandle {
    pub shared: Arc<HidShared>,
    tx: Sender<HidCommand>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl HidHandle {
    pub fn spawn() -> Self {
        let shared = Arc::new(HidShared {
            snapshot: Mutex::new(None),
            status: Mutex::new("Initialisation de l'interface HID…".to_owned()),
            haptic_left: AtomicU8::new(0),
            haptic_right: AtomicU8::new(0),
            haptic_active: AtomicBool::new(false),
            hd_active: AtomicBool::new(false),
            hd_queue: Mutex::new(VecDeque::with_capacity(32)),
            speaker_active: AtomicBool::new(false),
            speaker_volume: AtomicU8::new(70),
            opus_queue: Mutex::new(VecDeque::with_capacity(32)),
            manual_override: AtomicBool::new(false),
            connection: AtomicU8::new(CONN_NONE),
            release: AtomicBool::new(false),
            headphone: AtomicBool::new(false),
        });
        let (tx, rx) = bounded::<HidCommand>(256);
        let stop = Arc::new(AtomicBool::new(false));
        let join = {
            let shared = shared.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("hid-worker".into())
                .spawn(move || run(shared, rx, stop))
                .ok()
        };
        Self { shared, tx, stop, join }
    }

    pub fn send(&self, cmd: HidCommand) {
        let _ = self.tx.try_send(cmd);
    }

    pub fn snapshot(&self) -> Option<ControllerSnapshot> {
        self.shared.snapshot.lock().ok().and_then(|s| s.clone())
    }

    pub fn status(&self) -> String {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for HidHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// État de sortie souhaité, conservé entre deux connexions.
struct OutputState {
    out: OutputStruct,
    lightbar: [u8; 3],
    player_leds: u8,
    brightness: u8,
    mic_led: u8,
    left_trigger: TriggerEffect,
    right_trigger: TriggerEffect,
    manual_rumble: (u8, u8),
}

impl OutputState {
    fn new() -> Self {
        Self {
            out: OutputStruct::default(),
            lightbar: [0, 255, 0],
            player_leds: PLAYER_LED_OFF,
            brightness: 0,
            mic_led: MIC_LED_OFF,
            left_trigger: TriggerEffect::default(),
            right_trigger: TriggerEffect::default(),
            manual_rumble: (0, 0),
        }
    }

    /// Applique une commande ; renvoie la charge utile à émettre le cas échéant.
    fn apply(&mut self, cmd: HidCommand) -> Option<[u8; OUTPUT_STRUCT_LEN]> {
        match cmd {
            HidCommand::MicLed(v) => {
                self.mic_led = v;
                Some(self.out.apply_mic_led(v))
            }
            HidCommand::Lightbar(rgb) => {
                self.lightbar = rgb;
                Some(self.out.apply_lightbar(rgb))
            }
            HidCommand::PlayerLeds(v) => {
                self.player_leds = v;
                Some(self.out.apply_player_leds(v))
            }
            HidCommand::PlayerBrightness(v) => {
                self.brightness = v;
                Some(self.out.apply_player_brightness(v))
            }
            HidCommand::ManualRumble { left, right } => {
                self.manual_rumble = (left, right);
                None // émis par l'arbitrage de vibration
            }
            HidCommand::Triggers { left, right } => {
                self.left_trigger = left;
                self.right_trigger = right;
                Some(self.out.apply_triggers(&left, &right))
            }
        }
    }
}

struct Connected {
    dev: HidDevice,
    kind: ControllerKind,
    conn: ConnectionType,
    bt_seq: u8,
}

impl Connected {
    fn write(&mut self, payload: &[u8; OUTPUT_STRUCT_LEN]) -> hidapi::HidResult<usize> {
        let report = match self.conn {
            ConnectionType::Usb => build_usb_output(payload),
            ConnectionType::Bluetooth => {
                let r = build_bt_output(payload, self.bt_seq);
                self.bt_seq = self.bt_seq.wrapping_add(1);
                r
            }
        };
        self.dev.write(&report)
    }
}

fn run(shared: Arc<HidShared>, rx: Receiver<HidCommand>, stop: Arc<AtomicBool>) {
    let mut api = match HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            shared.set_status(format!("Impossible d'initialiser hidapi : {e}"));
            return;
        }
    };
    let mut state = OutputState::new();
    shared.set_status("Recherche d'une manette DualSense…");

    while !stop.load(Ordering::SeqCst) {
        if shared.release.load(Ordering::SeqCst) {
            // Manette libérée pour le pilote : l'état souhaité reste à jour, rien n'est émis.
            shared.set_status("Manette libérée le temps de régler sa fréquence d'interrogation…");
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(cmd) => {
                    let _ = state.apply(cmd);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            }
            continue;
        }
        match open_first_controller(&mut api) {
            Some(c) => {
                run_device(c, &shared, &rx, &stop, &mut state);
                if let Ok(mut s) = shared.snapshot.lock() {
                    *s = None;
                }
                shared.connection.store(CONN_NONE, Ordering::Relaxed);
                shared.headphone.store(false, Ordering::Relaxed);
                if !stop.load(Ordering::SeqCst) {
                    shared.set_status("Manette déconnectée — recherche en cours…");
                }
            }
            None => {
                // Pas de manette : on garde l'état souhaité à jour sans rien émettre.
                let deadline = Instant::now() + Duration::from_millis(800);
                while Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(cmd) => {
                            let _ = state.apply(cmd);
                        }
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
        }
    }
}

fn open_first_controller(api: &mut HidApi) -> Option<(Connected, String)> {
    if api.refresh_devices().is_err() {
        return None;
    }
    // Préférence à la collection Generic Desktop / Game Pad (filtre du testeur).
    let mut candidates: Vec<(CString, ControllerKind, bool, String, u8)> = api
        .device_list()
        .filter(|d| d.vendor_id() == VENDOR_ID_SONY)
        .filter_map(|d| {
            let kind = ControllerKind::from_product_id(d.product_id())?;
            let pref = if d.usage_page() == USAGE_PAGE_GENERIC_DESKTOP && d.usage() == USAGE_ID_GD_GAME_PAD {
                0u8
            } else {
                1u8
            };
            let bt = matches!(d.bus_type(), BusType::Bluetooth);
            let name = d
                .product_string()
                .map(|s| s.to_owned())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kind.label().to_owned());
            Some((d.path().to_owned(), kind, bt, name, pref))
        })
        .collect();
    candidates.sort_by_key(|c| c.4);
    let (path, kind, bt, name, _) = candidates.into_iter().next()?;
    let dev = api.open_path(&path).ok()?;
    let conn = if bt { ConnectionType::Bluetooth } else { ConnectionType::Usb };
    Some((Connected { dev, kind, conn, bt_seq: 0 }, name))
}

fn read_feature(dev: &HidDevice, id: u8, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; len];
    b[0] = id;
    match dev.get_feature_report(&mut b) {
        Ok(n) if n > 0 => {
            b.truncate(n);
            Some(b)
        }
        _ => None,
    }
}

fn publish(shared: &HidShared, snap: &ControllerSnapshot) {
    if let Ok(mut s) = shared.snapshot.lock() {
        *s = Some(snap.clone());
    }
}

fn run_device(
    (mut c, name): (Connected, String),
    shared: &HidShared,
    rx: &Receiver<HidCommand>,
    stop: &AtomicBool,
    state: &mut OutputState,
) {
    // La lecture du rapport 0x20 (infos firmware, FactoryInfo.vue) fait aussi basculer
    // une manette Bluetooth en mode de rapport complet 0x31.
    let firmware = read_feature(&c.dev, FIRMWARE_FEATURE_REPORT_ID, 80).and_then(|b| FirmwareInfo::parse(&b));

    let mut snap = ControllerSnapshot {
        device: DeviceSnapshot { name: name.clone(), kind: c.kind, connection: c.conn, firmware },
        input: None,
        report_hz: 0.0_f32,
        fresh_hz: 0.0_f32,
        reports_total: 0,
        bt_simple_mode: false,
    };
    publish(shared, &snap);
    shared.connection.store(conn_code(c.conn), Ordering::Relaxed);
    shared.set_status(format!("{} connectée", c.kind.label()));

    // Séquence d'initialisation puis rétablissement de l'état de sortie courant.
    let mut init: Vec<[u8; OUTPUT_STRUCT_LEN]> = vec![state.out.apply_init(c.kind)];
    init.push(state.out.apply_lightbar(state.lightbar));
    init.push(state.out.apply_player_leds(state.player_leds));
    init.push(state.out.apply_player_brightness(state.brightness));
    init.push(state.out.apply_mic_led(state.mic_led));
    let (lt, rt) = (state.left_trigger, state.right_trigger);
    init.push(state.out.apply_triggers(&lt, &rt));
    for p in &init {
        if c.write(p).is_err() {
            return;
        }
    }

    let mut buf = [0u8; 128];
    let mut window_start = Instant::now();
    let mut window_count = 0u32;
    let mut fresh_count = 0u32;
    let mut last_motion_ts: Option<u32> = None;
    let mut last_rumble: Option<(u8, u8)> = None;
    let mut last_rumble_at: Option<Instant> = None;
    let rumble_interval = match c.conn {
        ConnectionType::Usb => Duration::from_millis(4),
        ConnectionType::Bluetooth => Duration::from_millis(8),
    };
    let mut simple_since: Option<Instant> = None;
    let mut full_mode_requested = false;
    let mut last_publish = Instant::now();
    let silent_opus = silent_opus_frame();
    let hd_period = Duration::from_micros(1_000_000 * HAPTIC_SAMPLES_PER_FRAME as u64 / HAPTIC_RATE as u64);
    let mut hd_next_due = Instant::now();
    let mut hd_was_active = false;
    let mut hd_seq: u8 = 0;
    let mut hd_counter: u8 = 0;
    // Chemin audio USB envoyé par l'application (None : réglage de la manette inchangé).
    let mut audio_route: Option<bool> = None;

    loop {
        if stop.load(Ordering::SeqCst) || shared.release.load(Ordering::SeqCst) {
            // Arrêt ou libération : moteurs à zéro, gâchettes libérées, chemin audio par défaut.
            if audio_route.is_some() {
                let _ = c.write(&state.out.apply_audio_route(None));
            }
            let _ = c.write(&state.out.apply_rumble(0, 0));
            let off = TriggerEffect::default();
            let _ = c.write(&state.out.apply_triggers(&off, &off));
            return;
        }

        let speaker = shared.speaker_active.load(Ordering::Relaxed);
        let hd_bt = (shared.hd_active.load(Ordering::Relaxed) || speaker) && c.conn == ConnectionType::Bluetooth;
        match c.dev.read_timeout(&mut buf, if hd_bt { 1 } else { 4 }) {
            Ok(0) => {}
            Ok(n) => {
                let data = &buf[..n];
                match classify_report(data) {
                    ReportKind::Full(conn) => {
                        if conn != c.conn {
                            c.conn = conn;
                            snap.device.connection = conn;
                            shared.connection.store(conn_code(conn), Ordering::Relaxed);
                        }
                        simple_since = None;
                        snap.bt_simple_mode = false;
                        if let Some(input) = parse_input(data, c.kind) {
                            if last_motion_ts != Some(input.motion_timestamp) {
                                last_motion_ts = Some(input.motion_timestamp);
                                fresh_count += 1;
                            }
                            shared.headphone.store(input.headphone_connected, Ordering::Relaxed);
                            snap.input = Some(input);
                            snap.reports_total += 1;
                            window_count += 1;
                        }
                    }
                    ReportKind::BluetoothSimple => {
                        c.conn = ConnectionType::Bluetooth;
                        snap.device.connection = ConnectionType::Bluetooth;
                        snap.bt_simple_mode = true;
                        window_count += 1;
                        let since = *simple_since.get_or_insert_with(Instant::now);
                        // Hors sources : la lecture du rapport de calibration 0x05 force
                        // le mode complet si la lecture de 0x20 n'a pas suffi.
                        if !full_mode_requested && since.elapsed() > Duration::from_millis(1000) {
                            full_mode_requested = true;
                            let _ = read_feature(&c.dev, 0x05, 80);
                        }
                    }
                    ReportKind::BluetoothMicAudio | ReportKind::Unknown => {}
                }
            }
            Err(_) => return,
        }

        // Commandes de l'UI.
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    if let Some(p) = state.apply(cmd) {
                        if c.write(&p).is_err() {
                            return;
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let manual = state.manual_rumble != (0, 0);
        shared.manual_override.store(manual, Ordering::Relaxed);

        // Son vers la manette en USB : elle ne joue les voies 1-2 sur son haut-parleur (ou à
        // plein volume dans le casque) que sur ordre HID ; le chemin par défaut revient à l'arrêt.
        let route = (c.conn == ConnectionType::Usb && speaker).then(|| snap.input.is_some_and(|i| i.headphone_connected));
        if route != audio_route {
            if c.write(&state.out.apply_audio_route(route)).is_err() {
                return;
            }
            audio_route = route;
        }

        // Haptique HD Bluetooth : un rapport 0x36 toutes les 32/3000 s (≈ 10,67 ms).
        let hd = shared.hd_active.load(Ordering::Relaxed);
        if hd && !hd_was_active {
            // Coupe l'émulation de grondement (moteurs à 0), puis libère les bits 0/1.
            let p = state.out.apply_rumble(0, 0);
            if c.write(&p).is_err() {
                return;
            }
            state.out.valid_flag0 &= !0x03;
            last_rumble = Some((0, 0));
            hd_next_due = Instant::now();
        }
        hd_was_active = hd;
        if hd_bt {
            let now = Instant::now();
            if now.duration_since(hd_next_due) > Duration::from_millis(60) {
                hd_next_due = now; // rattrapage après une pause : pas de rafale
            }
            while Instant::now() >= hd_next_due {
                let frame = shared
                    .hd_queue
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front())
                    .unwrap_or([0u8; HAPTIC_FRAME_BYTES]);
                let opus = if speaker {
                    shared.opus_queue.lock().ok().and_then(|mut q| q.pop_front()).unwrap_or(silent_opus)
                } else {
                    silent_opus
                };
                let headphone = snap.input.is_some_and(|i| i.headphone_connected);
                let max = if headphone { HEADPHONE_VOLUME_MAX } else { SPEAKER_VOLUME_MAX };
                let volume = if speaker {
                    (shared.speaker_volume.load(Ordering::Relaxed).min(100) as u32 * max as u32 / 100) as u8
                } else {
                    0
                };
                let report = build_bt_report_six(&opus, &frame, hd_seq, hd_counter, volume, headphone);
                hd_seq = hd_seq.wrapping_add(1);
                hd_counter = hd_counter.wrapping_add(1);
                if c.dev.write(&report).is_err() {
                    return;
                }
                hd_next_due += hd_period;
            }
        }

        // Arbitrage vibration : moteur haptique audio prioritaire sur les curseurs manuels.
        let desired = if manual {
            state.manual_rumble
        } else if hd {
            (0, 0)
        } else if shared.haptic_active.load(Ordering::Relaxed) {
            (shared.haptic_left.load(Ordering::Relaxed), shared.haptic_right.load(Ordering::Relaxed))
        } else {
            state.manual_rumble
        };
        let rumble_due = last_rumble_at.is_none_or(|t| t.elapsed() >= rumble_interval);
        if (manual || !hd) && last_rumble != Some(desired) && rumble_due {
            let p = state.out.apply_rumble(desired.0, desired.1);
            if c.write(&p).is_err() {
                return;
            }
            last_rumble = Some(desired);
            last_rumble_at = Some(Instant::now());
        }

        let elapsed = window_start.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let secs = elapsed.as_secs_f32();
            snap.report_hz = window_count as f32 / secs;
            snap.fresh_hz = fresh_count as f32 / secs;
            window_count = 0;
            fresh_count = 0;
            window_start = Instant::now();
        }
        // Publication limitée (~500 Hz max) pour ne pas saturer le verrou.
        if last_publish.elapsed() >= Duration::from_millis(2) {
            publish(shared, &snap);
            last_publish = Instant::now();
        }
    }
}
