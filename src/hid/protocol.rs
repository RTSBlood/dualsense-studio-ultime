//! Protocole HID DualSense / DualSense Edge, transcrit depuis daidr/dualsense-tester
//! (`offset.util.ts`, `outputStruct.ts`, `OutputPanel.vue`, `TriggerEffect.vue`,
//! `crc32.util.ts`, `ds.util.ts`, `DSBack.vue`, `DSCover.vue`, `InputInfo.vue`).
//!
//! Convention d'indexation : les offsets « WebHID » ci-dessous excluent l'octet de
//! Report ID (comme `HIDInputReportEvent.data`). Avec `hidapi`, `buf[0]` est le
//! Report ID, donc `index_hidapi = offset_webhid + 1`.
//!
//! Module volontairement sans dépendance externe (testable seul).

pub const VENDOR_ID_SONY: u16 = 0x054C;
pub const PRODUCT_ID_DUALSENSE: u16 = 0x0CE6;
pub const PRODUCT_ID_DUALSENSE_EDGE: u16 = 0x0DF2;
pub const USAGE_PAGE_GENERIC_DESKTOP: u16 = 0x0001;
pub const USAGE_ID_GD_GAME_PAD: u16 = 0x0005;

pub const USB_INPUT_REPORT_ID: u8 = 0x01;
pub const USB_OUTPUT_REPORT_ID: u8 = 0x02;
pub const BT_REPORT_ID: u8 = 0x31;
pub const FIRMWARE_FEATURE_REPORT_ID: u8 = 0x20;

/// Taille du rapport d'entrée USB complet (ID inclus) : 504 bits de données + ID.
pub const USB_INPUT_LEN: usize = 64;
/// Taille du rapport d'entrée Bluetooth 0x31 (ID inclus) : 616 bits de données + ID.
pub const BT_INPUT_LEN: usize = 78;
/// Longueur de `OutputStruct.reportData` (47 champs d'un octet).
pub const OUTPUT_STRUCT_LEN: usize = 47;
/// Rapport de sortie USB envoyé via hidapi (ID 0x02 + 63 octets, zéros en fin).
pub const USB_OUTPUT_LEN: usize = 64;
/// Charge utile Bluetooth (sans ID) : 77 octets, CRC-32 dans les 4 derniers.
pub const BT_OUTPUT_PAYLOAD_LEN: usize = 77;
/// Rapport de sortie Bluetooth envoyé via hidapi (ID 0x31 + 77 octets).
pub const BT_OUTPUT_LEN: usize = 1 + BT_OUTPUT_PAYLOAD_LEN;

pub const CRC_SEED_OUTPUT: u8 = 0xA2;
/// Graine des rapports de fonctionnalité Bluetooth (`fillFeatureReportChecksum`).
pub const CRC_SEED_FEATURE: u8 = 0x53;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionType {
    Usb,
    Bluetooth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerKind {
    DualSense,
    DualSenseEdge,
}

impl ControllerKind {
    pub fn from_product_id(pid: u16) -> Option<Self> {
        match pid {
            PRODUCT_ID_DUALSENSE => Some(Self::DualSense),
            PRODUCT_ID_DUALSENSE_EDGE => Some(Self::DualSenseEdge),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DualSense => "DualSense",
            Self::DualSenseEdge => "DualSense Edge",
        }
    }
}

// ---------------------------------------------------------------------------
// CRC-32 (crc32.util.ts) : polynôme réfléchi 0xEDB88320, init 0xFFFFFFFF, XOR final.
// ---------------------------------------------------------------------------

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = make_crc_table();

/// CRC-32 de `prefix` concaténé à `data` (équivalent de `crc32(prefixBytes, dataView)`).
pub fn crc32(prefix: &[u8], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in prefix.iter().chain(data.iter()) {
        crc = (crc >> 8) ^ CRC_TABLE[((crc ^ b as u32) & 0xFF) as usize];
    }
    !crc
}

// ---------------------------------------------------------------------------
// Offsets d'entrée (offset.util.ts) — valeurs WebHID (sans Report ID).
// ---------------------------------------------------------------------------

/// Carte complète des offsets (tous les champs ne sont pas encore affichés).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct InputOffsets {
    pub stick_lx: usize,
    pub stick_ly: usize,
    pub stick_rx: usize,
    pub stick_ry: usize,
    pub trigger_l: usize,
    pub trigger_r: usize,
    pub sequence_num: usize,
    pub digital_keys: usize,
    pub incremental_number: usize,
    pub gyro_pitch: usize,
    pub gyro_yaw: usize,
    pub gyro_roll: usize,
    pub accel_x: usize,
    pub accel_y: usize,
    pub accel_z: usize,
    pub motion_timestamp: usize,
    pub motion_temperature: usize,
    pub touch_data: usize,
    pub at_status0: usize,
    pub at_status1: usize,
    pub host_timestamp: usize,
    pub at_status2: usize,
    /// DualSense : deviceTimestamp ; Edge : None (remplacé par activeProfile/triggerLevel).
    pub device_timestamp: Option<usize>,
    /// Edge uniquement.
    pub active_profile: Option<usize>,
    /// Edge uniquement.
    pub trigger_level: Option<usize>,
    pub status0: usize,
    pub status1: usize,
    pub status2: usize,
    pub aes_cmac: usize,
    /// Bluetooth uniquement (73), 0 en USB.
    pub crc32: usize,
}

impl InputOffsets {
    pub fn new(kind: ControllerKind, conn: ConnectionType) -> Self {
        let num = match conn {
            ConnectionType::Usb => 0,
            ConnectionType::Bluetooth => 1,
        };
        let edge = kind == ControllerKind::DualSenseEdge;
        let mut o = Self {
            stick_lx: num,
            stick_ly: 1 + num,
            stick_rx: 2 + num,
            stick_ry: 3 + num,
            trigger_l: 4 + num,
            trigger_r: 5 + num,
            sequence_num: 6 + num,
            digital_keys: 7 + num,
            incremental_number: 11 + num,
            gyro_pitch: 15 + num,
            gyro_yaw: 17 + num,
            gyro_roll: 19 + num,
            accel_x: 21 + num,
            accel_y: 23 + num,
            accel_z: 25 + num,
            motion_timestamp: 27 + num,
            motion_temperature: 31 + num,
            touch_data: 32 + num,
            at_status0: 41 + num,
            at_status1: 42 + num,
            host_timestamp: 43 + num,
            at_status2: 47 + num,
            device_timestamp: if edge { None } else { Some(48 + num) },
            active_profile: if edge { Some(48 + num) } else { None },
            trigger_level: if edge { Some(49 + num) } else { None },
            status0: 52 + num,
            status1: 53 + num,
            status2: 54 + num,
            aes_cmac: 55 + num,
            crc32: 0,
        };
        if conn == ConnectionType::Bluetooth {
            o.crc32 = 73;
            // Particularité reproduite telle quelle : l'Edge en Bluetooth lit sequenceNum à 0.
            if edge {
                o.sequence_num = 0;
            }
        }
        o
    }
}

/// Conversion d'un offset WebHID vers un index dans le tampon `hidapi`.
#[inline]
pub const fn hid_index(webhid_offset: usize) -> usize {
    webhid_offset + 1
}

// ---------------------------------------------------------------------------
// Décodage des entrées.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Buttons {
    pub triangle: bool,
    pub circle: bool,
    pub cross: bool,
    pub square: bool,
    pub l1: bool,
    pub r1: bool,
    pub create: bool,
    pub options: bool,
    pub l3: bool,
    pub r3: bool,
    pub ps: bool,
    pub touchpad: bool,
    pub mic: bool,
    pub dpad_up: bool,
    pub dpad_right: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchPoint {
    /// Octet brut : bit 7 = 1 → aucun contact ; bits 0-6 = compteur de contact.
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

impl TouchPoint {
    pub fn active(&self) -> bool {
        self.id < 128
    }
}

pub const TOUCHPAD_RANGE_X: f32 = 1920.0;
pub const TOUCHPAD_RANGE_Y: f32 = 1080.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeStatus {
    Discharging,
    Charging,
    Complete,
    AbnormalVoltage,
    AbnormalTemperature,
    ChargingError,
    Unknown(u8),
}

impl ChargeStatus {
    pub fn from_nibble(n: u8) -> Self {
        match n {
            0 => Self::Discharging,
            1 => Self::Charging,
            2 => Self::Complete,
            10 => Self::AbnormalVoltage,
            11 => Self::AbnormalTemperature,
            15 => Self::ChargingError,
            other => Self::Unknown(other),
        }
    }

    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Discharging => "Sur batterie",
            Self::Charging => "En charge",
            Self::Complete => "Charge terminée",
            Self::AbnormalVoltage => "Tension anormale",
            Self::AbnormalTemperature => "Température anormale",
            Self::ChargingError => "Erreur de charge",
            Self::Unknown(_) => "Inconnu",
        }
    }

    pub fn is_charging(self) -> bool {
        matches!(self, Self::Charging | Self::Complete)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputState {
    pub stick_lx: u8,
    pub stick_ly: u8,
    pub stick_rx: u8,
    pub stick_ry: u8,
    pub trigger_l: u8,
    pub trigger_r: u8,
    pub sequence: u8,
    pub buttons: Buttons,
    /// Nibble D-pad brut (0 = haut … 7 = haut-gauche, 8 = neutre).
    pub dpad_raw: u8,
    /// Octet keys2 brut (bits 4-7 non documentés dans les sources ; affichés tels quels).
    pub keys2_raw: u8,
    /// Pitch, Yaw, Roll (int16 LE, valeurs brutes).
    pub gyro: [i16; 3],
    /// X, Y, Z (int16 LE, valeurs brutes).
    pub accel: [i16; 3],
    pub motion_timestamp: u32,
    pub touch: [TouchPoint; 2],
    pub status0: u8,
    pub status1: u8,
    pub charge: ChargeStatus,
    /// 0..=10 (paliers de 10 %), 10 = 100 %.
    pub battery_level: u8,
    pub headphone_connected: bool,
    pub mic_connected: bool,
    pub edge_active_profile: Option<u8>,
    pub edge_trigger_level: Option<u8>,
}

impl InputState {
    /// Pourcentage approximatif (milieu du palier) pour l'affichage compact.
    pub fn battery_percent(&self) -> Option<u8> {
        match self.battery_level {
            10 => Some(100),
            l @ 0..=9 => Some(l * 10 + 5),
            _ => None,
        }
    }

    pub fn battery_range_label(&self) -> String {
        match self.battery_level {
            10 => "100 %".to_owned(),
            l @ 0..=9 => {
                let lo = l as u32 * 10;
                format!("{} – {} %", lo, lo + 9)
            }
            _ => "Inconnu".to_owned(),
        }
    }
}

/// `normalizeThumbStickAxis` : [0, 255] → [-1, +1].
#[inline]
pub fn normalize_stick(v: u8) -> f32 {
    (2.0_f32 * v as f32) / 255.0_f32 - 1.0_f32
}

/// Résultat de classification d'un rapport d'entrée hidapi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportKind {
    /// Rapport complet exploitable.
    Full(ConnectionType),
    /// Rapport Bluetooth « simplifié » 0x01 (avant passage en mode complet).
    BluetoothSimple,
    /// Trame audio micro Bluetooth (0x31 avec type de charge utile 0x02).
    BluetoothMicAudio,
    Unknown,
}

pub fn classify_report(buf: &[u8]) -> ReportKind {
    if buf.is_empty() {
        return ReportKind::Unknown;
    }
    match buf[0] {
        USB_INPUT_REPORT_ID if buf.len() >= USB_INPUT_LEN => ReportKind::Full(ConnectionType::Usb),
        USB_INPUT_REPORT_ID => ReportKind::BluetoothSimple,
        BT_REPORT_ID if buf.len() >= BT_INPUT_LEN => {
            // microphoneProtocol.ts : (data[0] & 0x0F) === 0x02 → trame audio.
            if buf[1] & 0x0F == 0x02 {
                ReportKind::BluetoothMicAudio
            } else {
                ReportKind::Full(ConnectionType::Bluetooth)
            }
        }
        _ => ReportKind::Unknown,
    }
}

#[inline]
fn u8_at(buf: &[u8], off: usize) -> u8 {
    buf.get(hid_index(off)).copied().unwrap_or(0)
}

#[inline]
fn i16_at(buf: &[u8], off: usize) -> i16 {
    let i = hid_index(off);
    match (buf.get(i), buf.get(i + 1)) {
        (Some(&a), Some(&b)) => i16::from_le_bytes([a, b]),
        _ => 0,
    }
}

#[inline]
fn u32_at(buf: &[u8], off: usize) -> u32 {
    let i = hid_index(off);
    if buf.len() >= i + 4 {
        u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]])
    } else {
        0
    }
}

fn touch_at(buf: &[u8], base: usize) -> TouchPoint {
    let id = u8_at(buf, base);
    let b1 = u8_at(buf, base + 1) as u16;
    let b2 = u8_at(buf, base + 2) as u16;
    let b3 = u8_at(buf, base + 3) as u16;
    TouchPoint {
        id,
        x: ((b2 & 0x0F) << 8) | b1,
        y: (b3 << 4) | (b2 >> 4),
    }
}

/// Décode un rapport d'entrée complet (tampon hidapi, Report ID en `buf[0]`).
pub fn parse_input(buf: &[u8], kind: ControllerKind) -> Option<InputState> {
    let conn = match classify_report(buf) {
        ReportKind::Full(c) => c,
        _ => return None,
    };
    let o = InputOffsets::new(kind, conn);

    let keys0 = u8_at(buf, o.digital_keys);
    let keys1 = u8_at(buf, o.digital_keys + 1);
    let keys2 = u8_at(buf, o.digital_keys + 2);
    let dir = keys0 & 0x0F;
    // DPadDirection : U=0, UR=1, R=2, RD=3, D=4, LD=5, L=6, UL=7.
    let buttons = Buttons {
        triangle: keys0 & 0x80 != 0,
        circle: keys0 & 0x40 != 0,
        cross: keys0 & 0x20 != 0,
        square: keys0 & 0x10 != 0,
        l1: keys1 & 0x01 != 0,
        r1: keys1 & 0x02 != 0,
        create: keys1 & 0x10 != 0,
        options: keys1 & 0x20 != 0,
        l3: keys1 & 0x40 != 0,
        r3: keys1 & 0x80 != 0,
        ps: keys2 & 0x01 != 0,
        touchpad: keys2 & 0x02 != 0,
        mic: keys2 & 0x04 != 0,
        dpad_up: matches!(dir, 0 | 1 | 7),
        dpad_right: matches!(dir, 1..=3),
        dpad_down: matches!(dir, 3..=5),
        dpad_left: matches!(dir, 5..=7),
    };

    let status0 = u8_at(buf, o.status0);
    let status1 = u8_at(buf, o.status1);
    let charge = ChargeStatus::from_nibble((status0 & 0xF0) >> 4);
    let mut battery_level = status0 & 0x0F;
    if charge == ChargeStatus::Complete {
        battery_level = 10;
    }

    Some(InputState {
        stick_lx: u8_at(buf, o.stick_lx),
        stick_ly: u8_at(buf, o.stick_ly),
        stick_rx: u8_at(buf, o.stick_rx),
        stick_ry: u8_at(buf, o.stick_ry),
        trigger_l: u8_at(buf, o.trigger_l),
        trigger_r: u8_at(buf, o.trigger_r),
        sequence: u8_at(buf, o.sequence_num),
        buttons,
        dpad_raw: dir,
        keys2_raw: keys2,
        gyro: [i16_at(buf, o.gyro_pitch), i16_at(buf, o.gyro_yaw), i16_at(buf, o.gyro_roll)],
        accel: [i16_at(buf, o.accel_x), i16_at(buf, o.accel_y), i16_at(buf, o.accel_z)],
        motion_timestamp: u32_at(buf, o.motion_timestamp),
        touch: [touch_at(buf, o.touch_data), touch_at(buf, o.touch_data + 4)],
        status0,
        status1,
        charge,
        battery_level,
        headphone_connected: status1 & 0x01 != 0,
        mic_connected: status1 & 0x02 != 0,
        edge_active_profile: o.active_profile.map(|off| u8_at(buf, off)),
        edge_trigger_level: o.trigger_level.map(|off| u8_at(buf, off)),
    })
}

/// Équivalent de `fillFeatureReportChecksum` : CRC des 4 derniers octets d'un
/// rapport de fonctionnalité Bluetooth (`buf[0]` = Report ID, comme en hidapi).
#[allow(dead_code)] // réservé aux commandes de test (0x80) en Bluetooth
pub fn fill_feature_checksum(buf: &mut [u8]) {
    if buf.len() < 5 {
        return;
    }
    let n = buf.len();
    let crc = crc32(&[CRC_SEED_FEATURE], &buf[..n - 4]);
    buf[n - 4..].copy_from_slice(&crc.to_le_bytes());
}

// ---------------------------------------------------------------------------
// Rapport de fonctionnalité 0x20 (FactoryInfo.vue → getFirmwareInfo).
// Les rapports de fonctionnalité incluent déjà le Report ID en [0] en WebHID
// comme en hidapi : les offsets sont donc identiques.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct FirmwareInfo {
    pub build_date: String,
    pub build_time: String,
    pub fw_type: u16,
    pub sw_series: u16,
    pub hw_info: u32,
    pub main_fw_version: u32,
    pub device_info: [u8; 12],
    pub update_version: u16,
    pub sbl_fw_version: u32,
    pub dsp_fw_version: u32,
    pub spider_dsp_fw_version: u32,
}

impl FirmwareInfo {
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 60 || buf[0] != FIRMWARE_FEATURE_REPORT_ID {
            return None;
        }
        let text = |a: usize, b: usize| -> String {
            String::from_utf8_lossy(&buf[a..b]).trim_end_matches('\0').trim().to_owned()
        };
        let u16le = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]);
        let u32le = |i: usize| u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        let mut device_info = [0u8; 12];
        device_info.copy_from_slice(&buf[32..44]);
        Some(Self {
            build_date: text(1, 12),
            build_time: text(12, 20),
            fw_type: u16le(20),
            sw_series: u16le(22),
            hw_info: u32le(24),
            main_fw_version: u32le(28),
            device_info,
            update_version: u16le(44),
            sbl_fw_version: u32le(48),
            dsp_fw_version: u32le(52),
            spider_dsp_fw_version: u32le(56),
        })
    }

    pub fn format_update_version(&self) -> String {
        format!("{:X}.{:02X}", (self.update_version >> 8) & 0xFF, self.update_version & 0xFF)
    }

    pub fn format_three_part(v: u32) -> String {
        format!("{}.{}.{}", (v >> 24) & 0xFF, (v >> 16) & 0xFF, v & 0xFFFF)
    }

    pub fn format_dsp(&self) -> String {
        format!("{:04X}_{:04X}", (self.dsp_fw_version >> 16) & 0xFFFF, self.dsp_fw_version & 0xFFFF)
    }
}

// ---------------------------------------------------------------------------
// Rapport de sortie (outputStruct.ts / OutputPanel.vue / TriggerEffect.vue).
// ---------------------------------------------------------------------------

/// `MuteButtonLedControl`.
pub const MIC_LED_OFF: u8 = 0;
pub const MIC_LED_ON: u8 = 1;
pub const MIC_LED_BLINK: u8 = 2;

/// `PlayerLedControl`.
pub const PLAYER_LED_OFF: u8 = 0x00;
pub const PLAYER_LED_1: u8 = 0x04;
pub const PLAYER_LED_2: u8 = 0x0A;
pub const PLAYER_LED_3: u8 = 0x15;
pub const PLAYER_LED_4: u8 = 0x1B;
pub const PLAYER_LED_ALL: u8 = 0x1F;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerMode {
    Off = 0x00,
    Resistance = 0x01,
    Trigger = 0x02,
    AutoTrigger = 0x06,
}

impl TriggerMode {
    pub const ALL: [TriggerMode; 4] = [Self::Off, Self::Resistance, Self::Trigger, Self::AutoTrigger];

    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Off => "Désactivé",
            Self::Resistance => "Résistance continue",
            Self::Trigger => "Gâchette (point de déclic)",
            Self::AutoTrigger => "Gâchette automatique (vibration)",
        }
    }

    pub fn uses_start(self) -> bool {
        !matches!(self, Self::Off)
    }
    pub fn uses_end(self) -> bool {
        matches!(self, Self::Trigger)
    }
    pub fn uses_force(self) -> bool {
        !matches!(self, Self::Off)
    }
    pub fn uses_frequency(self) -> bool {
        matches!(self, Self::AutoTrigger)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerEffect {
    pub mode: TriggerMode,
    pub start: u8,
    pub end: u8,
    pub force: u8,
    /// 0..=15
    pub frequency: u8,
}

impl Default for TriggerEffect {
    fn default() -> Self {
        Self { mode: TriggerMode::Off, start: 0, end: 0, force: 0, frequency: 0 }
    }
}

impl TriggerEffect {
    /// Valeurs par défaut appliquées au changement de mode (watch currentTriggerEffect).
    pub fn with_mode_defaults(mode: TriggerMode, previous: TriggerEffect) -> Self {
        let mut e = previous;
        e.mode = mode;
        match mode {
            TriggerMode::Resistance => {
                e.start = 40;
                e.force = 230;
            }
            TriggerMode::Trigger => {
                e.start = 15;
                e.end = 100;
                e.force = 255;
            }
            TriggerMode::AutoTrigger => {
                e.start = 20;
                e.force = 255;
                e.frequency = 10;
            }
            TriggerMode::Off => {}
        }
        e
    }

    /// Mode + 10 paramètres (adaptiveTrigger{Side}Mode / Param0..9).
    pub fn to_bytes(self) -> [u8; 11] {
        let mut b = [0u8; 11];
        b[0] = self.mode as u8;
        let params: &[u8] = match self.mode {
            TriggerMode::Resistance => &[self.start, self.force],
            TriggerMode::Trigger => &[self.start, self.end, self.force],
            TriggerMode::AutoTrigger => &[self.frequency.min(15), self.force, self.start],
            TriggerMode::Off => &[],
        };
        b[1..1 + params.len()].copy_from_slice(params);
        b
    }
}

/// Miroir exact de `OutputStruct` (47 octets, ordre `sort`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputStruct {
    pub valid_flag0: u8,
    pub valid_flag1: u8,
    pub motor_right: u8,
    pub motor_left: u8,
    pub headphone_volume: u8,
    pub speaker_volume: u8,
    pub mic_volume: u8,
    pub audio_control: u8,
    pub mute_led_control: u8,
    pub power_save_mute_control: u8,
    pub right_trigger: [u8; 11],
    pub left_trigger: [u8; 11],
    pub reserved0_3: [u8; 4],
    pub haptic_volume: u8,
    pub audio_control2: u8,
    pub valid_flag2: u8,
    pub reserved7: u8,
    pub reserved8: u8,
    pub lightbar_setup: u8,
    pub led_brightness: u8,
    pub player_indicator: u8,
    pub led_r: u8,
    pub led_g: u8,
    pub led_b: u8,
}

impl Default for OutputStruct {
    fn default() -> Self {
        Self {
            valid_flag0: 0,
            valid_flag1: 0xF7,
            motor_right: 0,
            motor_left: 0,
            headphone_volume: 0,
            speaker_volume: 0,
            mic_volume: 0,
            audio_control: 0,
            mute_led_control: 0,
            power_save_mute_control: 0,
            right_trigger: [0; 11],
            left_trigger: [0; 11],
            reserved0_3: [0; 4],
            haptic_volume: 0,
            audio_control2: 0,
            valid_flag2: 0,
            reserved7: 0,
            reserved8: 0,
            lightbar_setup: 0,
            led_brightness: 0,
            player_indicator: 0,
            led_r: 0,
            led_g: 255,
            led_b: 0,
        }
    }
}

#[inline]
fn bit(n: u8) -> u8 {
    1u8 << n
}

impl OutputStruct {
    pub fn to_bytes(&self) -> [u8; OUTPUT_STRUCT_LEN] {
        let mut d = [0u8; OUTPUT_STRUCT_LEN];
        d[0] = self.valid_flag0;
        d[1] = self.valid_flag1;
        d[2] = self.motor_right;
        d[3] = self.motor_left;
        d[4] = self.headphone_volume;
        d[5] = self.speaker_volume;
        d[6] = self.mic_volume;
        d[7] = self.audio_control;
        d[8] = self.mute_led_control;
        d[9] = self.power_save_mute_control;
        d[10..21].copy_from_slice(&self.right_trigger);
        d[21..32].copy_from_slice(&self.left_trigger);
        d[32..36].copy_from_slice(&self.reserved0_3);
        d[36] = self.haptic_volume;
        d[37] = self.audio_control2;
        d[38] = self.valid_flag2;
        d[39] = self.reserved7;
        d[40] = self.reserved8;
        d[41] = self.lightbar_setup;
        d[42] = self.led_brightness;
        d[43] = self.player_indicator;
        d[44] = self.led_r;
        d[45] = self.led_g;
        d[46] = self.led_b;
        d
    }

    // Chaque méthode reproduit le couple before()/after() de OutputPanel.vue
    // et renvoie la charge utile à envoyer (capturée entre before et after).

    /// onMounted. Écart volontaire : les bits 4-7 de validFlag0 (volumes casque,
    /// haut-parleur, micro, contrôle audio) ne sont pas armés afin de ne pas forcer
    /// ces volumes à 0. Le bit 3 (gâchette gauche) est armé en plus du bit 2.
    pub fn apply_init(&mut self, kind: ControllerKind) -> [u8; OUTPUT_STRUCT_LEN] {
        for n in [0u8, 1, 2, 3] {
            self.valid_flag0 |= bit(n);
        }
        if kind == ControllerKind::DualSenseEdge {
            self.valid_flag2 |= bit(1);
            self.lightbar_setup = 2; // bitShiftByte(2, 0)
        }
        let out = self.to_bytes();
        for n in [0u8, 1, 2, 3] {
            self.valid_flag0 &= !bit(n);
        }
        if kind == ControllerKind::DualSenseEdge {
            self.valid_flag2 &= !bit(1);
        }
        out
    }

    pub fn apply_mic_led(&mut self, value: u8) -> [u8; OUTPUT_STRUCT_LEN] {
        self.mute_led_control = value;
        self.valid_flag1 |= bit(0);
        self.valid_flag1 &= !bit(3);
        let out = self.to_bytes();
        self.valid_flag1 &= !bit(0);
        out
    }

    pub fn apply_lightbar(&mut self, rgb: [u8; 3]) -> [u8; OUTPUT_STRUCT_LEN] {
        self.led_r = rgb[0];
        self.led_g = rgb[1];
        self.led_b = rgb[2];
        self.valid_flag1 |= bit(2);
        self.valid_flag1 &= !bit(3);
        let out = self.to_bytes();
        self.valid_flag1 &= !bit(2);
        out
    }

    pub fn apply_player_leds(&mut self, value: u8) -> [u8; OUTPUT_STRUCT_LEN] {
        self.player_indicator = value;
        self.valid_flag1 |= bit(4);
        self.valid_flag1 &= !bit(3);
        let out = self.to_bytes();
        self.valid_flag1 &= !bit(4);
        out
    }

    /// 0 = élevée, 1 = moyenne, 2 = faible (PlayerLedBrightness).
    pub fn apply_player_brightness(&mut self, value: u8) -> [u8; OUTPUT_STRUCT_LEN] {
        self.led_brightness = value;
        self.valid_flag2 |= bit(0);
        self.valid_flag1 &= !bit(3);
        let out = self.to_bytes();
        self.valid_flag2 &= !bit(0);
        out
    }

    /// Moteur gauche = « lourd » (bcVibrationLeft), droit = « léger » (bcVibrationRight).
    /// Les bits 0 et 1 de validFlag0 restent armés (after() vide dans la source).
    pub fn apply_rumble(&mut self, left: u8, right: u8) -> [u8; OUTPUT_STRUCT_LEN] {
        self.motor_left = left;
        self.motor_right = right;
        self.valid_flag0 |= bit(0) | bit(1);
        self.to_bytes()
    }

    pub fn apply_triggers(&mut self, left: &TriggerEffect, right: &TriggerEffect) -> [u8; OUTPUT_STRUCT_LEN] {
        self.left_trigger = left.to_bytes();
        self.right_trigger = right.to_bytes();
        self.valid_flag0 |= bit(3) | bit(2);
        let out = self.to_bytes();
        self.valid_flag0 &= !(bit(3) | bit(2));
        out
    }

    /// Chemin audio en USB (`audioControl`, bits 4-5 : OutputPathSelect, hors sources).
    /// En USB, la manette ne joue les voies 1-2 de son périphérique audio sur son
    /// haut-parleur que sur cet ordre. `None` : chemin par défaut (casque G/D) ;
    /// `Some(false)` : voie droite vers le haut-parleur, volume maximal ;
    /// `Some(true)` : casque branché, volume casque maximal.
    pub fn apply_audio_route(&mut self, route: Option<bool>) -> [u8; OUTPUT_STRUCT_LEN] {
        let speaker = route == Some(false);
        self.audio_control = (self.audio_control & !0x30) | if speaker { 0x30 } else { 0x00 };
        self.valid_flag0 |= bit(7);
        match route {
            Some(true) => {
                self.headphone_volume = HEADPHONE_VOLUME_MAX;
                self.valid_flag0 |= bit(4);
            }
            Some(false) => {
                self.speaker_volume = SPEAKER_VOLUME_MAX;
                self.valid_flag0 |= bit(5);
            }
            None => {}
        }
        let out = self.to_bytes();
        self.valid_flag0 &= !(bit(4) | bit(5) | bit(7));
        out
    }
}

/// Rapport USB pour `hidapi::HidDevice::write` : `[0x02, payload…]` complété à 64 octets.
pub fn build_usb_output(payload: &[u8; OUTPUT_STRUCT_LEN]) -> Vec<u8> {
    let mut b = vec![0u8; USB_OUTPUT_LEN];
    b[0] = USB_OUTPUT_REPORT_ID;
    b[1..1 + OUTPUT_STRUCT_LEN].copy_from_slice(payload);
    b
}

/// Rapport Bluetooth pour `hidapi` : `[0x31, seq<<4, 0x10, payload…, CRC32 LE]` (78 octets).
/// CRC calculé sur `[0xA2, 0x31] + charge utile[0..73]`, soit `[0xA2] + buf[0..74]`.
pub fn build_bt_output(payload: &[u8; OUTPUT_STRUCT_LEN], seq: u8) -> Vec<u8> {
    let mut b = vec![0u8; BT_OUTPUT_LEN];
    b[0] = BT_REPORT_ID;
    b[1] = (seq & 0x0F) << 4;
    b[2] = 0x10;
    b[3..3 + OUTPUT_STRUCT_LEN].copy_from_slice(payload);
    let crc = crc32(&[CRC_SEED_OUTPUT], &b[..BT_OUTPUT_LEN - 4]);
    b[BT_OUTPUT_LEN - 4..].copy_from_slice(&crc.to_le_bytes());
    b
}

// ---------------------------------------------------------------------------
// Rapport Bluetooth 0x36 : audio + haptique PCM (btAudioStream.ts → buildReportSix).
// Les actionneurs de la DualSense sont des bobines mobiles : ce flux PCM les pilote
// directement (c'est ce qui permet « d'entendre » la musique dans les poignées),
// contrairement à l'émulation de grondement des bits 0/1 de validFlag0.
// ---------------------------------------------------------------------------

pub const BT_AUDIO_REPORT_ID: u8 = 0x36;
/// 398 octets au total, ID compris.
pub const BT_AUDIO_REPORT_LEN: usize = 398;
pub const OPUS_FRAME_BYTES: usize = 200;
pub const HAPTIC_FRAME_BYTES: usize = 64;
/// Fréquence d'échantillonnage du flux haptique (HAPTIC_RATE).
pub const HAPTIC_RATE: u32 = 3000;
/// 32 échantillons par voie et par rapport (64 octets / 2 voies).
pub const HAPTIC_SAMPLES_PER_FRAME: usize = 32;

/// Trame Opus CELT 48 kHz stéréo 10 ms CBR 160 kb/s (200 octets) de silence,
/// produite par libopus avec les paramètres de `encodeOpusFrames`
/// (application « lowdelay ») — équivalent de `encodeSilentOpusFrame`.
pub fn silent_opus_frame() -> [u8; OPUS_FRAME_BYTES] {
    let mut f = [0u8; OPUS_FRAME_BYTES];
    f[0] = 0xF4;
    f[1] = 0xFF;
    f[2] = 0xFE;
    f
}

/// `floatToInt8Byte` : [-1, 1] → int8 (complément à deux).
#[inline]
pub fn float_to_i8_byte(f: f32) -> u8 {
    ((f.clamp(-1.0_f32, 1.0_f32) * 127.0_f32).round() as i32 as i8) as u8
}

/// Volume maximal du haut-parleur / du casque (audioVolume.ts).
pub const SPEAKER_VOLUME_MAX: u8 = 0x64;
pub const HEADPHONE_VOLUME_MAX: u8 = 0x7F;
/// Débit réel consommé par la manette en Bluetooth (Opus encodé « à 48 kHz »).
pub const BT_AUDIO_RATE: u32 = 45_000;

/// Assemble un rapport 0x36 complet pour hidapi (`buf[0]` = 0x36).
/// Charge utile WebHID `p[i]` → `buf[i + 1]`. CRC : `crc32([0xA2, 0x36], p[0..393])`.
pub fn build_bt_report_six(
    opus: &[u8; OPUS_FRAME_BYTES],
    haptic: &[u8; HAPTIC_FRAME_BYTES],
    seq: u8,
    frame_counter: u8,
    volume: u8,
    headphone: bool,
) -> Vec<u8> {
    let mut b = vec![0u8; BT_AUDIO_REPORT_LEN];
    b[0] = BT_AUDIO_REPORT_ID;
    let p = &mut b[1..];
    p[0] = (seq & 0x0F) << 4;
    // Sous-paquet de contrôle : seuls les bits audio de validFlag0 sont armés (haut-parleur).
    p[1] = 0x90;
    p[2] = 0x3F;
    // Haut-parleur : validFlag0 bits 5 + 7 ; casque : bits 4 + 7.
    if headphone {
        p[3] = 0x90;
        p[7] = volume;
    } else {
        p[3] = 0xA0;
        p[8] = volume;
    }
    p[4] = 0x00;
    p[10] = 0x09;
    // Sous-paquet audio (Opus).
    p[66] = 0x91;
    p[67] = 0x07;
    p[68] = 0xFE;
    p[69..74].fill(0x40);
    p[74] = frame_counter;
    p[75] = if headphone { 0x96 } else { 0x93 };
    p[76] = 0xC8;
    p[77..77 + OPUS_FRAME_BYTES].copy_from_slice(opus);
    // Sous-paquet haptique : 32 échantillons int8 par voie, gauche/droite entrelacés.
    p[277] = 0x92;
    p[278] = 0x40;
    p[279..279 + HAPTIC_FRAME_BYTES].copy_from_slice(haptic);
    let n = b.len();
    let crc = crc32(&[CRC_SEED_OUTPUT], &b[..n - 4]);
    b[n - 4..].copy_from_slice(&crc.to_le_bytes());
    b
}

/// Conversion HSV → RVB pour l'effet arc-en-ciel (pas de 2° toutes les 33 ms).
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0_f32);
    let c = v * s;
    let x = c * (1.0_f32 - ((h / 60.0_f32) % 2.0_f32 - 1.0_f32).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0_f32) as u32 {
        0 => (c, x, 0.0_f32),
        1 => (x, c, 0.0_f32),
        2 => (0.0_f32, c, x),
        3 => (0.0_f32, x, c),
        4 => (x, 0.0_f32, c),
        _ => (c, 0.0_f32, x),
    };
    [
        ((r + m) * 255.0_f32).round() as u8,
        ((g + m) * 255.0_f32).round() as u8,
        ((b + m) * 255.0_f32).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_ieee_check_value() {
        // Valeur de contrôle CRC-32/ISO-HDLC pour "123456789".
        assert_eq!(crc32(&[], b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"1234", b"56789"), 0xCBF4_3926);
    }

    #[test]
    fn feature_checksum_seed() {
        let mut b = vec![0x80u8, 1, 2, 0, 0, 0, 0];
        fill_feature_checksum(&mut b);
        assert_eq!(&b[3..], &crc32(&[0x53, 0x80, 1, 2], &[]).to_le_bytes());
    }

    #[test]
    fn report_six_layout() {
        let h = [0x11u8; HAPTIC_FRAME_BYTES];
        let r = build_bt_report_six(&silent_opus_frame(), &h, 3, 7, 0x4B, false);
        assert_eq!(r.len(), 398);
        assert_eq!(r[0], 0x36);
        assert_eq!(r[1], 0x30);
        assert_eq!(r[2], 0x90);
        assert_eq!(r[9], 0x4B);
        assert_eq!(r[67], 0x91);
        assert_eq!(r[75], 7);
        assert_eq!(r[78], 0xF4);
        assert_eq!(r[278], 0x92);
        assert_eq!(r[279], 0x40);
        assert_eq!(&r[280..344], &h[..]);
        let crc = crc32(&[0xA2, 0x36], &r[1..394]);
        assert_eq!(&r[394..], &crc.to_le_bytes());
        assert_eq!(float_to_i8_byte(-1.0), 0x81);
        assert_eq!(float_to_i8_byte(1.0), 0x7F);
    }

    #[test]
    fn output_struct_layout() {
        let s = OutputStruct::default();
        let b = s.to_bytes();
        assert_eq!(b.len(), 47);
        assert_eq!(b[1], 0xF7);
        assert_eq!(b[45], 255);
    }

    #[test]
    fn usb_report_shift() {
        let mut s = OutputStruct::default();
        let p = s.apply_rumble(0xAA, 0x55);
        let r = build_usb_output(&p);
        assert_eq!(r.len(), 64);
        assert_eq!(r[0], 0x02);
        assert_eq!(r[1] & 0x03, 0x03); // validFlag0
        assert_eq!(r[3], 0x55); // bcVibrationRight (payload 2)
        assert_eq!(r[4], 0xAA); // bcVibrationLeft (payload 3)
    }

    #[test]
    fn bt_report_layout_and_crc() {
        let mut s = OutputStruct::default();
        let p = s.apply_lightbar([1, 2, 3]);
        let r = build_bt_output(&p, 0x13);
        assert_eq!(r.len(), 78);
        assert_eq!(r[0], 0x31);
        assert_eq!(r[1], 0x30);
        assert_eq!(r[2], 0x10);
        assert_eq!(r[3 + 44], 1);
        assert_eq!(r[3 + 45], 2);
        assert_eq!(r[3 + 46], 3);
        // Equivalent WebHID : crc32([0xA2, 0x31], newData[0..73]).
        let web: Vec<u8> = r[1..].to_vec();
        let crc = crc32(&[0xA2, 0x31], &web[..73]);
        assert_eq!(&r[74..78], &crc.to_le_bytes());
    }

    #[test]
    fn audio_route_flags() {
        let mut s = OutputStruct::default();
        let p = s.apply_audio_route(Some(false));
        assert_eq!(p[0] & 0xB0, 0xA0, "volume haut-parleur + contrôle audio");
        assert_eq!(p[5], SPEAKER_VOLUME_MAX);
        assert_eq!(p[7] & 0x30, 0x30, "voie droite vers le haut-parleur");
        assert_eq!(s.valid_flag0 & 0xB0, 0, "drapeaux désarmés après envoi");
        let p = s.apply_audio_route(Some(true));
        assert_eq!(p[0] & 0xB0, 0x90, "volume casque + contrôle audio");
        assert_eq!(p[4], HEADPHONE_VOLUME_MAX);
        assert_eq!(p[7] & 0x30, 0x00);
        let p = s.apply_audio_route(None);
        assert_eq!(p[0] & 0xB0, 0x80, "contrôle audio seul");
        assert_eq!(p[7] & 0x30, 0x00, "chemin par défaut");
    }

    #[test]
    fn trigger_param_order() {
        let e = TriggerEffect::with_mode_defaults(TriggerMode::AutoTrigger, TriggerEffect::default());
        assert_eq!(e.to_bytes()[..4], [0x06, 10, 255, 20]);
        let e = TriggerEffect::with_mode_defaults(TriggerMode::Trigger, TriggerEffect::default());
        assert_eq!(e.to_bytes()[..4], [0x02, 15, 100, 255]);
        let e = TriggerEffect::with_mode_defaults(TriggerMode::Resistance, TriggerEffect::default());
        assert_eq!(e.to_bytes()[..3], [0x01, 40, 230]);
    }

    #[test]
    fn flags_after_ops() {
        let mut s = OutputStruct::default();
        let p = s.apply_mic_led(MIC_LED_ON);
        assert_eq!(p[1], 0xF7); // bit0 déjà armé, bit3 déjà nul
        assert_eq!(s.valid_flag1, 0xF6);
        let p = s.apply_player_leds(PLAYER_LED_2);
        assert_eq!(p[1], 0xF6);
        assert_eq!(s.valid_flag1, 0xE6);
        let p = s.apply_triggers(&TriggerEffect::default(), &TriggerEffect::default());
        assert_eq!(p[0] & 0x0C, 0x0C);
        assert_eq!(s.valid_flag0 & 0x0C, 0);
    }

    #[test]
    fn parse_usb_and_bt_alignment() {
        // USB : buf[0]=0x01, LX à buf[1], boutons à buf[8].
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[1] = 0xFF; // LX
        usb[8] = 0x80 | 0x02; // triangle + dpad droite
        usb[10] = 0x04; // mic
        usb[16] = 0x34;
        usb[17] = 0x12; // gyro pitch = 0x1234
        usb[33] = 0x05; // touch id actif
        usb[34] = 0x80; // x low
        usb[35] = 0x37; // x high nibble 7, y low nibble 3
        usb[36] = 0x21; // y high
        usb[53] = 0x15; // status0 : en charge, niveau 5
        usb[54] = 0x03;
        let s = parse_input(&usb, ControllerKind::DualSense).unwrap();
        assert_eq!(s.stick_lx, 0xFF);
        assert!(s.buttons.triangle && s.buttons.dpad_right && s.buttons.mic);
        assert_eq!(s.gyro[0], 0x1234);
        assert_eq!(s.touch[0].x, 0x780);
        assert_eq!(s.touch[0].y, 0x213);
        assert!(s.touch[0].active());
        assert_eq!(s.charge, ChargeStatus::Charging);
        assert_eq!(s.battery_level, 5);
        assert!(s.headphone_connected && s.mic_connected);

        // BT : même contenu décalé d'un octet (tag en buf[1]).
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        bt[1] = 0x01;
        bt[2..65].copy_from_slice(&usb[1..64]);
        let b = parse_input(&bt, ControllerKind::DualSense).unwrap();
        assert_eq!(b.stick_lx, s.stick_lx);
        assert_eq!(b.gyro, s.gyro);
        assert_eq!(b.touch, s.touch);
        assert_eq!(b.battery_level, 5);

        bt[1] = 0x02;
        assert_eq!(classify_report(&bt), ReportKind::BluetoothMicAudio);
    }
}
