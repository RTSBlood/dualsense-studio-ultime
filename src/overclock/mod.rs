//! « Overclock » de la fréquence d'interrogation USB de la manette.
//!
//! Windows n'offre aucune API pour changer l'intervalle d'interrogation d'un point de
//! terminaison USB : le contrôleur hôte suit le `bInterval` déclaré par la manette
//! (DualSense : High-Speed, `bInterval` 6 → 4 ms → 250 Hz). Le pilote filtre tiers
//! hidusbf (SweetLow, <https://github.com/LordOfMice/hidusbf>) réécrit ce `bInterval`
//! dans la requête SELECT_CONFIGURATION, pour les seuls points de terminaison
//! d'interruption : l'audio isochrone de la manette n'est pas touché.
//!
//! Format relevé dans hidusbf.sys 1.2.0.x (AddDevice et traitement des URB) :
//! - `hidusbf` dans les LowerFilters du nœud USB parent (composite) de la manette ;
//! - valeur DWORD `bInterval` dans la clé logicielle (DIREG_DRV) de ce nœud, lue à la
//!   construction de la pile : la manette doit être redémarrée pour l'appliquer.
//!
//! La sonde (`sys`) fonctionne sans droits ; les écritures passent par une copie élevée
//! de l'exécutable (`helper`, fenêtre UAC). Rien n'est possible en Bluetooth.

mod helper;
mod manager;
#[cfg(windows)]
mod sys;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hid::protocol::{ControllerKind, PRODUCT_ID_DUALSENSE, PRODUCT_ID_DUALSENSE_EDGE, VENDOR_ID_SONY};

pub use helper::run_from_args;
pub use manager::OverclockHandle;

/// Fréquences proposées dans l'interface (Hz) ; 0 = valeur d'origine de la manette.
/// Au-delà de 1000 Hz, il faut un périphérique High-Speed (micro-trames de 125 µs) :
/// 8000 Hz est le maximum de l'USB 2.0 pour un point de terminaison d'interruption.
pub const TARGETS: [u32; 6] = [0, 500, 1000, 2000, 4000, 8000];
/// Nom du service et du filtre posés par hidusbf.
pub const FILTER_NAME: &str = "hidusbf";
/// Premier argument qui fait démarrer l'exécutable en aide élevée.
pub const HELPER_FLAG: &str = "--overclock-helper";

pub const MSG_SERVICE_MISSING: &str = "Le pilote hidusbf n'est pas installé. Téléchargez-le depuis \
    github.com/LordOfMice/hidusbf, lancez DRIVER\\Setup.exe en administrateur, cliquez sur « Install Service », \
    puis sur Actualiser ici. L'application n'installe pas ce pilote elle-même.";
pub const MSG_BLUETOOTH: &str = "Bluetooth : la fréquence est fixée par la manette et la liaison radio (environ \
    500 à 800 Hz mesurés). Windows ne permet pas de la modifier ; branchez la manette en USB pour l'overclock.";
pub const MSG_MEMORY_INTEGRITY: &str = "L'intégrité de la mémoire est activée : la version « patching » de hidusbf \
    installée ne peut pas se charger. Désactivez-la (Sécurité Windows → Sécurité de l'appareil → Isolation du noyau) \
    puis redémarrez Windows, ou installez la version NoPatch de hidusbf.";
pub const MSG_ABOVE_1000: &str = "Au-delà de 1000 Hz, rien ne garantit que la manette produise des données plus \
    fraîches : comparez « Données nouvelles » à la fréquence mesurée. La charge processeur augmente aussi.";

pub fn sanitize_target(hz: u32) -> u32 {
    if TARGETS.contains(&hz) {
        hz
    } else {
        0
    }
}

pub fn target_label(hz: u32) -> String {
    match hz {
        0 => "Origine".to_owned(),
        8000 => "8000 Hz (maximum USB)".to_owned(),
        _ => format!("{hz} Hz"),
    }
}

// ---------------------------------------------------------------------------
// Vitesse USB et intervalle d'interrogation.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbSpeed {
    Low,
    Full,
    High,
    Super,
}

impl UsbSpeed {
    /// Champ `Speed` de USB_NODE_CONNECTION_INFORMATION_EX.
    pub fn from_raw(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Low),
            1 => Some(Self::Full),
            2 => Some(Self::High),
            3 => Some(Self::Super),
            _ => None,
        }
    }

    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Low => "USB Low-Speed",
            Self::Full => "USB Full-Speed",
            Self::High => "USB High-Speed",
            Self::Super => "USB SuperSpeed",
        }
    }
}

/// Période d'interrogation (µs) d'un point de terminaison d'interruption.
/// High/SuperSpeed : 2^(bInterval − 1) micro-trames de 125 µs. Low/Full-Speed :
/// `bInterval` trames de 1 ms, arrondi à la puissance de deux inférieure comme le font
/// les contrôleurs hôtes.
pub fn period_us(speed: UsbSpeed, b_interval: u8) -> Option<u32> {
    match speed {
        UsbSpeed::High | UsbSpeed::Super => (1..=16).contains(&b_interval).then(|| 125u32 << (b_interval - 1)),
        UsbSpeed::Low | UsbSpeed::Full => {
            (b_interval > 0).then(|| (1u32 << (31 - u32::from(b_interval).leading_zeros())) * 1000)
        }
    }
}

pub fn rate_hz(speed: UsbSpeed, b_interval: u8) -> Option<f32> {
    period_us(speed, b_interval).map(|p| 1_000_000.0_f32 / p as f32)
}

/// Fréquence maximale d'un point de terminaison d'interruption à cette vitesse
/// (Low-Speed : plancher de 8 ms imposé par Windows).
pub fn max_rate_hz(speed: UsbSpeed) -> u32 {
    match speed {
        UsbSpeed::High | UsbSpeed::Super => 8000,
        UsbSpeed::Full => 1000,
        UsbSpeed::Low => 125,
    }
}

/// `bInterval` donnant exactement `hz` à cette vitesse. Low-Speed exclu : il faudrait
/// modifier le pilote du contrôleur hôte, et une DualSense n'est jamais Low-Speed.
pub fn b_interval_for(speed: UsbSpeed, hz: u32) -> Option<u8> {
    if hz == 0 || 1_000_000 % hz != 0 || speed == UsbSpeed::Low {
        return None;
    }
    let period = 1_000_000 / hz;
    (1..=16u8).find(|&b| period_us(speed, b) == Some(period))
}

/// Point de terminaison d'interruption IN de l'interface HID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidEndpoint {
    pub address: u8,
    pub b_interval: u8,
}

/// Cherche le premier point de terminaison d'interruption IN d'une interface HID
/// (classe 3) dans un descripteur de configuration complet.
pub fn find_hid_interrupt_in(config: &[u8]) -> Option<HidEndpoint> {
    let mut i = 0usize;
    let mut in_hid_interface = false;
    while i + 2 <= config.len() {
        let len = config[i] as usize;
        if len < 2 || i + len > config.len() {
            break;
        }
        match config[i + 1] {
            // Interface : bInterfaceClass en +5 (3 = HID).
            4 if len >= 9 => in_hid_interface = config[i + 5] == 3,
            // Point de terminaison : adresse en +2, attributs en +3, bInterval en +6.
            5 if len >= 7 && in_hid_interface => {
                let (address, attributes) = (config[i + 2], config[i + 3]);
                if address & 0x80 != 0 && attributes & 0x03 == 0x03 {
                    return Some(HidEndpoint { address, b_interval: config[i + 6] });
                }
            }
            _ => {}
        }
        i += len;
    }
    None
}

// ---------------------------------------------------------------------------
// Registre : LowerFilters (REG_MULTI_SZ) et identifiants d'instance.
// ---------------------------------------------------------------------------

/// Décode un REG_MULTI_SZ (UTF-16LE) ; s'arrête à la première chaîne vide.
pub fn parse_multi_sz(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut out = Vec::new();
    for s in units.split(|&u| u == 0) {
        if s.is_empty() {
            break;
        }
        out.push(String::from_utf16_lossy(s));
    }
    out
}

/// Encode une liste en REG_MULTI_SZ (double zéro final).
pub fn build_multi_sz(items: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in items.iter().filter(|s| !s.is_empty()) {
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

pub fn has_filter(list: &[String]) -> bool {
    list.iter().any(|f| f.eq_ignore_ascii_case(FILTER_NAME))
}

/// Ajoute hidusbf en fin de liste, sans toucher aux autres filtres.
pub fn with_filter(list: &[String]) -> Vec<String> {
    let mut v = list.to_vec();
    if !has_filter(&v) {
        v.push(FILTER_NAME.to_owned());
    }
    v
}

pub fn without_filter(list: &[String]) -> Vec<String> {
    list.iter().filter(|f| !f.eq_ignore_ascii_case(FILTER_NAME)).cloned().collect()
}

/// Modèle si `instance_id` désigne le nœud USB parent d'une DualSense ou d'une Edge
/// (`USB\VID_054C&PID_0CE6\…`), jamais une de ses interfaces (`…&MI_03\…`).
pub fn controller_node_kind(instance_id: &str) -> Option<ControllerKind> {
    let id = instance_id.to_ascii_uppercase();
    [(PRODUCT_ID_DUALSENSE, ControllerKind::DualSense), (PRODUCT_ID_DUALSENSE_EDGE, ControllerKind::DualSenseEdge)]
        .into_iter()
        .find_map(|(pid, kind)| {
            let prefix = format!("USB\\VID_{VENDOR_ID_SONY:04X}&PID_{pid:04X}\\");
            let rest = id.strip_prefix(&prefix)?;
            (!rest.is_empty() && !rest.contains('\\')).then_some(kind)
        })
}

// ---------------------------------------------------------------------------
// Compte rendu de sonde (lecture seule, sans droits).
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Missing,
    Stopped,
    Running,
    /// Erreur Windows à l'interrogation du gestionnaire de services.
    Unknown(u32),
}

impl ServiceState {
    pub fn label_fr(&self) -> String {
        match self {
            Self::Missing => "non installé".to_owned(),
            Self::Stopped => "installé, arrêté".to_owned(),
            Self::Running => "installé, démarré".to_owned(),
            Self::Unknown(code) => format!("inconnu (erreur {code})"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverInfo {
    pub version: String,
    pub description: String,
}

impl DriverInfo {
    /// Les versions « patching » modifient USBXHCI.SYS en mémoire : elles ne se
    /// chargent pas quand l'intégrité de la mémoire est activée.
    pub fn is_patching(&self) -> bool {
        !self.description.to_ascii_lowercase().contains("no patching")
    }

    pub fn variant_fr(&self) -> &'static str {
        if self.is_patching() {
            "« patching »"
        } else {
            "NoPatch"
        }
    }
}

/// Nœud USB de la manette tel que le voit Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeReport {
    pub instance_id: String,
    pub kind: ControllerKind,
    pub speed: Option<UsbSpeed>,
    /// `bInterval` déclaré par la manette (descripteur de configuration).
    pub original_b_interval: Option<u8>,
    /// `bInterval` du canal d'entrée ouvert, selon le concentrateur USB.
    pub effective_b_interval: Option<u8>,
    /// Valeur `bInterval` de hidusbf dans la clé logicielle du nœud.
    pub override_b_interval: Option<u8>,
    pub lower_filters: Vec<String>,
    /// Code de problème du Gestionnaire de périphériques (None = pas de problème).
    pub problem: Option<u32>,
    pub usb_error: Option<String>,
}

impl NodeReport {
    pub fn filter_installed(&self) -> bool {
        has_filter(&self.lower_filters)
    }

    pub fn original_hz(&self) -> Option<f32> {
        rate_hz(self.speed?, self.original_b_interval?)
    }

    pub fn effective_hz(&self) -> Option<f32> {
        rate_hz(self.speed?, self.effective_b_interval?)
    }

    /// Fréquence configurée par hidusbf : filtre posé et valeur présente.
    pub fn configured_hz(&self) -> Option<f32> {
        if !self.filter_installed() {
            return None;
        }
        rate_hz(self.speed?, self.override_b_interval?)
    }

    /// Cible configurée sur ce nœud (0 = origine).
    pub fn configured_target(&self) -> u32 {
        self.configured_hz().map_or(0, |hz| hz.round() as u32)
    }

    /// Reste-t-il quelque chose de hidusbf à retirer ?
    pub fn has_hidusbf_config(&self) -> bool {
        self.filter_installed() || self.override_b_interval.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    /// Nœud USB de la manette (None si elle n'est pas branchée en USB).
    pub node: Option<NodeReport>,
    pub service: ServiceState,
    pub driver: Option<DriverInfo>,
    /// Intégrité de la mémoire (HVCI) selon le réglage de Windows.
    pub memory_integrity: Option<bool>,
    /// L'application tourne déjà en administrateur (pas de fenêtre UAC).
    pub elevated: bool,
}

pub fn probe() -> ProbeReport {
    #[cfg(windows)]
    {
        sys::probe()
    }
    #[cfg(not(windows))]
    {
        ProbeReport { node: None, service: ServiceState::Missing, driver: None, memory_integrity: None, elevated: false }
    }
}

// ---------------------------------------------------------------------------
// Protocole de l'aide élevée.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperRequest {
    Apply { instance_id: String, target_hz: u32 },
    Revert { instance_id: String },
}

impl HelperRequest {
    pub fn to_args(&self, result: &Path) -> Vec<String> {
        let mut v = vec![HELPER_FLAG.to_owned()];
        match self {
            Self::Apply { instance_id, target_hz } => {
                v.extend(["apply".to_owned(), instance_id.clone(), target_hz.to_string()])
            }
            Self::Revert { instance_id } => v.extend(["revert".to_owned(), instance_id.clone()]),
        }
        v.push(result.to_string_lossy().into_owned());
        v
    }

    /// Analyse les arguments (sans le nom de l'exécutable) ; renvoie aussi le chemin du compte rendu.
    pub fn from_args(args: &[String]) -> Result<(Self, PathBuf), String> {
        let check_id = |id: &str| {
            controller_node_kind(id).map(|_| id.to_owned()).ok_or_else(|| format!("nœud USB inattendu : {id}"))
        };
        match args {
            [flag, op, id, hz, result] if flag == HELPER_FLAG && op == "apply" => {
                let target_hz = hz.parse::<u32>().map_err(|_| format!("fréquence invalide : {hz}"))?;
                if target_hz == 0 || !TARGETS.contains(&target_hz) {
                    return Err(format!("fréquence non proposée : {target_hz} Hz"));
                }
                Ok((Self::Apply { instance_id: check_id(id)?, target_hz }, PathBuf::from(result)))
            }
            [flag, op, id, result] if flag == HELPER_FLAG && op == "revert" => {
                Ok((Self::Revert { instance_id: check_id(id)? }, PathBuf::from(result)))
            }
            _ => Err("arguments de l'aide administrateur invalides".to_owned()),
        }
    }

    pub fn is_apply(&self) -> bool {
        matches!(self, Self::Apply { .. })
    }

    pub fn target_hz(&self) -> u32 {
        match self {
            Self::Apply { target_hz, .. } => *target_hz,
            Self::Revert { .. } => 0,
        }
    }
}

/// Ligne de commande Windows (règles de CommandLineToArgvW), pour ShellExecuteExW.
pub fn join_command_line(args: &[String]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelperCode {
    /// Filtre posé et manette redémarrée.
    Applied,
    /// Filtre retiré et manette redémarrée.
    Reverted,
    /// Registre écrit, mais Windows n'a pas pu redémarrer la manette.
    ReplugNeeded,
    /// La manette ne démarrait plus avec le filtre : retour automatique à l'origine.
    RolledBack,
    ServiceMissing,
    ServiceCannotStart,
    DeviceNotFound,
    UnsupportedSpeed,
    InvalidRequest,
    RegistryError,
    RestartError,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperOutcome {
    pub code: HelperCode,
    /// true = application d'une fréquence, false = retour à l'origine.
    pub apply: bool,
    pub target_hz: u32,
    /// Code d'erreur Windows associé (0 si aucun).
    pub win32: u32,
    /// Code de problème du Gestionnaire de périphériques (0 si aucun).
    pub problem: u32,
    pub detail: String,
}

impl HelperOutcome {
    pub fn new(req: Option<&HelperRequest>, code: HelperCode) -> Self {
        Self {
            code,
            apply: req.is_some_and(HelperRequest::is_apply),
            target_hz: req.map_or(0, HelperRequest::target_hz),
            win32: 0,
            problem: 0,
            detail: String::new(),
        }
    }

    pub fn with_win32(mut self, code: u32) -> Self {
        self.win32 = code;
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn success(&self) -> bool {
        matches!(self.code, HelperCode::Applied | HelperCode::Reverted | HelperCode::ReplugNeeded)
    }

    pub fn message_fr(&self) -> String {
        let hz = self.target_hz;
        match self.code {
            HelperCode::Applied => format!(
                "{hz} Hz appliqués : filtre hidusbf posé et manette redémarrée. Comparez avec la fréquence mesurée."
            ),
            HelperCode::Reverted => {
                "Valeur d'origine rétablie : filtre hidusbf retiré et manette redémarrée.".to_owned()
            }
            HelperCode::ReplugNeeded if self.apply => format!(
                "Réglage {hz} Hz enregistré, mais Windows n'a pas pu redémarrer la manette : une application la garde \
                 sans doute ouverte (Steam, DS4Windows, un jeu…). Débranchez puis rebranchez le câble USB pour l'appliquer."
            ),
            HelperCode::ReplugNeeded => "Filtre hidusbf retiré, mais Windows n'a pas pu redémarrer la manette : \
                 débranchez puis rebranchez le câble USB pour revenir à la fréquence d'origine."
                .to_owned(),
            HelperCode::RolledBack => format!(
                "La manette ne démarrait plus avec le filtre hidusbf (code de problème {}) : retour automatique à la \
                 valeur d'origine. Vérifiez l'installation de hidusbf.",
                self.problem
            ),
            HelperCode::ServiceMissing => "Le service hidusbf n'est pas installé : lancez son Setup.exe en \
                 administrateur et cliquez sur « Install Service », puis réessayez."
                .to_owned(),
            HelperCode::ServiceCannotStart => {
                let cause = match self.win32 {
                    577 => "Windows refuse la signature du pilote (erreur 577) : installez la version signée récente \
                            de hidusbf."
                        .to_owned(),
                    193 => "le pilote ne peut pas se charger (erreur 193) : l'intégrité de la mémoire bloque la \
                            version « patching ». Désactivez-la ou installez la version NoPatch."
                        .to_owned(),
                    1058 => "le service est désactivé (erreur 1058).".to_owned(),
                    other => format!("erreur Windows {other}."),
                };
                format!("Le pilote hidusbf ne démarre pas : {cause} Aucun filtre n'a été posé, la manette n'est pas modifiée.")
            }
            HelperCode::DeviceNotFound => {
                "Manette introuvable sur ce port USB : rebranchez-la, cliquez sur Actualiser puis réessayez.".to_owned()
            }
            HelperCode::UnsupportedSpeed => {
                format!("{hz} Hz n'est pas réalisable à la vitesse USB de cette manette.")
            }
            HelperCode::InvalidRequest => format!("Requête refusée par l'aide administrateur : {}", self.detail),
            HelperCode::RegistryError => format!(
                "Écriture du registre impossible (erreur Windows {}) : {}. La manette n'a pas été redémarrée.",
                self.win32, self.detail
            ),
            HelperCode::RestartError => format!(
                "Le registre est à jour mais le redémarrage de la manette a échoué (erreur Windows {}) : débranchez \
                 puis rebranchez le câble USB.",
                self.win32
            ),
            HelperCode::Unsupported => "Cette fonction n'est disponible que sous Windows.".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_speed_intervals() {
        assert_eq!(period_us(UsbSpeed::High, 6), Some(4000));
        assert_eq!(rate_hz(UsbSpeed::High, 6), Some(250.0_f32));
        assert_eq!(rate_hz(UsbSpeed::High, 4), Some(1000.0_f32));
        assert_eq!(rate_hz(UsbSpeed::High, 1), Some(8000.0_f32));
        assert_eq!(period_us(UsbSpeed::High, 0), None);
        assert_eq!(period_us(UsbSpeed::High, 17), None);
        assert_eq!(b_interval_for(UsbSpeed::High, 1000), Some(4));
        assert_eq!(b_interval_for(UsbSpeed::High, 500), Some(5));
        assert_eq!(b_interval_for(UsbSpeed::High, 2000), Some(3));
        assert_eq!(b_interval_for(UsbSpeed::High, 4000), Some(2));
        assert_eq!(b_interval_for(UsbSpeed::High, 8000), Some(1));
        assert_eq!(b_interval_for(UsbSpeed::Super, 1000), Some(4));
        assert_eq!(max_rate_hz(UsbSpeed::High), 8000);
        // Toutes les fréquences proposées sont réalisables en High-Speed, sans dépasser le maximum.
        for t in TARGETS.into_iter().filter(|&t| t > 0) {
            assert!(b_interval_for(UsbSpeed::High, t).is_some(), "{t} Hz");
            assert!(t <= max_rate_hz(UsbSpeed::High));
        }
    }

    #[test]
    fn full_speed_intervals() {
        assert_eq!(rate_hz(UsbSpeed::Full, 1), Some(1000.0_f32));
        assert_eq!(rate_hz(UsbSpeed::Full, 4), Some(250.0_f32));
        // 6 ms est arrondi à 4 ms par le contrôleur hôte.
        assert_eq!(period_us(UsbSpeed::Full, 6), Some(4000));
        assert_eq!(period_us(UsbSpeed::Full, 0), None);
        assert_eq!(b_interval_for(UsbSpeed::Full, 1000), Some(1));
        assert_eq!(b_interval_for(UsbSpeed::Full, 500), Some(2));
        assert_eq!(b_interval_for(UsbSpeed::Low, 1000), None);
        assert_eq!(b_interval_for(UsbSpeed::High, 0), None);
        assert_eq!(b_interval_for(UsbSpeed::High, 300), None);
        // Full-Speed : trames de 1 ms, donc rien au-delà de 1000 Hz.
        assert_eq!(b_interval_for(UsbSpeed::Full, 2000), None);
        assert_eq!(b_interval_for(UsbSpeed::Full, 8000), None);
        assert_eq!(max_rate_hz(UsbSpeed::Full), 1000);
    }

    /// Configuration inspirée de la DualSense : audio (isochrone) puis HID (interruption).
    fn dualsense_like_config() -> Vec<u8> {
        let mut c = vec![9, 2, 0, 0, 4, 1, 0, 0xC0, 250];
        c.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0, 0]); // contrôle audio
        c.extend_from_slice(&[9, 4, 1, 1, 2, 1, 2, 0, 0]); // flux audio (alt 1)
        c.extend_from_slice(&[7, 5, 0x01, 0x09, 0x88, 0x01, 4]); // isochrone OUT, bInterval 4
        c.extend_from_slice(&[9, 4, 3, 0, 2, 3, 0, 0, 0]); // HID
        c.extend_from_slice(&[9, 0x21, 0x11, 0x01, 0, 1, 0x22, 0x11, 0x01]); // descripteur HID
        c.extend_from_slice(&[7, 5, 0x84, 0x03, 0x40, 0x00, 6]); // interruption IN
        c.extend_from_slice(&[7, 5, 0x03, 0x03, 0x40, 0x00, 6]); // interruption OUT
        let total = c.len() as u16;
        c[2..4].copy_from_slice(&total.to_le_bytes());
        c
    }

    #[test]
    fn parses_hid_endpoint() {
        let ep = find_hid_interrupt_in(&dualsense_like_config()).unwrap();
        assert_eq!(ep, HidEndpoint { address: 0x84, b_interval: 6 });
        assert_eq!(find_hid_interrupt_in(&[9, 2, 9, 0]), None);
        assert_eq!(find_hid_interrupt_in(&[]), None);
        // Descripteur tronqué : pas de lecture hors limites.
        assert_eq!(find_hid_interrupt_in(&dualsense_like_config()[..40]), None);
    }

    #[test]
    fn multi_sz_round_trip_and_filters() {
        let list = vec!["autre".to_owned(), "HidUsbF".to_owned()];
        assert_eq!(parse_multi_sz(&build_multi_sz(&list)), list);
        assert_eq!(build_multi_sz(&[]), vec![0, 0]);
        assert!(parse_multi_sz(&[]).is_empty());
        assert!(has_filter(&list));
        assert_eq!(without_filter(&list), vec!["autre".to_owned()]);
        assert_eq!(with_filter(&list), list);
        assert_eq!(with_filter(&["autre".to_owned()]), vec!["autre".to_owned(), "hidusbf".to_owned()]);
    }

    #[test]
    fn controller_nodes() {
        assert_eq!(controller_node_kind(r"USB\VID_054C&PID_0CE6\5&1A2B3C4D&0&2"), Some(ControllerKind::DualSense));
        assert_eq!(controller_node_kind(r"usb\vid_054c&pid_0df2\5&ABC&0&2"), Some(ControllerKind::DualSenseEdge));
        assert_eq!(controller_node_kind(r"USB\VID_054C&PID_0CE6&MI_03\6&1A2B3C4D&0&0003"), None);
        assert_eq!(controller_node_kind(r"USB\VID_054C&PID_0CE6\"), None);
        assert_eq!(controller_node_kind(r"USB\VID_046D&PID_C077\5&1"), None);
        assert_eq!(controller_node_kind(r"HID\VID_054C&PID_0CE6&MI_03\A&1"), None);
    }

    #[test]
    fn helper_args_round_trip() {
        let path = PathBuf::from(r"C:\Users\Jean Dupont\AppData\Local\Temp\oc.json");
        for req in [
            HelperRequest::Apply { instance_id: r"USB\VID_054C&PID_0CE6\5&1A2B3C4D&0&2".to_owned(), target_hz: 1000 },
            HelperRequest::Apply { instance_id: r"USB\VID_054C&PID_0DF2\8&1&0&3".to_owned(), target_hz: 8000 },
            HelperRequest::Revert { instance_id: r"USB\VID_054C&PID_0DF2\8&1&0&3".to_owned() },
        ] {
            let args = req.to_args(&path);
            assert_eq!(HelperRequest::from_args(&args), Ok((req.clone(), path.clone())));
        }
        let bad = |v: &[&str]| HelperRequest::from_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_err();
        assert!(bad(&[HELPER_FLAG, "apply", r"USB\VID_054C&PID_0CE6\1", "3000", "r.json"]));
        assert!(bad(&[HELPER_FLAG, "apply", r"USB\VID_054C&PID_0CE6\1", "16000", "r.json"]));
        assert!(bad(&[HELPER_FLAG, "apply", r"USB\VID_054C&PID_0CE6&MI_03\1", "1000", "r.json"]));
        assert!(bad(&[HELPER_FLAG, "revert", r"USB\VID_1234&PID_0001\1", "r.json"]));
        assert!(bad(&["--autre"]));
    }

    #[test]
    fn command_line_quoting() {
        assert_eq!(quote_arg(r"USB\VID_054C&PID_0CE6\8&2D&0&6"), r"USB\VID_054C&PID_0CE6\8&2D&0&6");
        assert_eq!(quote_arg(r"C:\Mes Documents\a.json"), r#""C:\Mes Documents\a.json""#);
        assert_eq!(quote_arg(r"C:\dossier avec espace\"), r#""C:\dossier avec espace\\""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_arg(""), r#""""#);
        assert_eq!(join_command_line(&["a".to_owned(), "b c".to_owned()]), r#"a "b c""#);
    }

    #[test]
    fn outcome_json_and_messages() {
        let req = HelperRequest::Apply { instance_id: r"USB\VID_054C&PID_0CE6\1".to_owned(), target_hz: 1000 };
        let o = HelperOutcome::new(Some(&req), HelperCode::ServiceCannotStart).with_win32(193);
        let back: HelperOutcome = serde_json::from_str(&serde_json::to_string(&o).unwrap()).unwrap();
        assert_eq!(back, o);
        assert!(!o.success());
        assert!(o.message_fr().contains("193"));
        assert!(HelperOutcome::new(Some(&req), HelperCode::Applied).message_fr().contains("1000 Hz"));
        assert!(HelperOutcome::new(None, HelperCode::ReplugNeeded).success());
    }

    #[test]
    fn node_report_targets() {
        let mut n = NodeReport {
            instance_id: r"USB\VID_054C&PID_0CE6\1".to_owned(),
            kind: ControllerKind::DualSense,
            speed: Some(UsbSpeed::High),
            original_b_interval: Some(6),
            effective_b_interval: Some(6),
            override_b_interval: None,
            lower_filters: Vec::new(),
            problem: None,
            usb_error: None,
        };
        assert_eq!(n.original_hz(), Some(250.0_f32));
        assert_eq!(n.configured_target(), 0);
        assert!(!n.has_hidusbf_config());
        n.override_b_interval = Some(4);
        assert_eq!(n.configured_target(), 0, "valeur sans filtre : inactive");
        assert!(n.has_hidusbf_config());
        n.lower_filters = vec!["hidusbf".to_owned()];
        assert_eq!(n.configured_target(), 1000);
        n.override_b_interval = Some(1);
        assert_eq!(n.configured_target(), 8000);
        assert_eq!(sanitize_target(1000), 1000);
        assert_eq!(sanitize_target(8000), 8000);
        assert_eq!(sanitize_target(3000), 0);
        assert_eq!(target_label(0), "Origine");
        assert_eq!(target_label(8000), "8000 Hz (maximum USB)");
    }

    #[test]
    fn driver_variants() {
        let patching = DriverInfo { version: "1.2.0.14".into(), description: "hidusbf Lower Filter (1KHz Version)".into() };
        let nopatch = DriverInfo {
            version: "1.2.0.12".into(),
            description: "hidusbf Lower Filter (Base Version - No Patching Drivers of USB Controllers)".into(),
        };
        assert!(patching.is_patching());
        assert!(!nopatch.is_patching());
    }
}
