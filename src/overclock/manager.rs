//! Thread de travail de l'overclock : sondes et opérations administrateur, hors de l'UI.
//! L'interface ne fait que lire un état partagé et poster des commandes (canal borné).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};

use super::{b_interval_for, helper, probe, HelperRequest, ProbeReport, ServiceState, MSG_SERVICE_MISSING};
use crate::hid::protocol::{ConnectionType, ControllerKind};
use crate::hid::worker::{ControllerSnapshot, HidShared, CONN_NONE};

#[derive(Clone, Copy, Debug)]
enum Command {
    Probe,
    Apply(u32),
    Revert,
}

/// État partagé avec l'interface (cloné à chaque image).
#[derive(Clone, Debug, Default)]
pub struct OverclockView {
    /// Dernière sonde terminée.
    pub report: Option<ProbeReport>,
    /// Opération en cours, avec son libellé.
    pub busy: Option<String>,
    /// Compte rendu de la dernière opération : (succès, message).
    pub last: Option<(bool, String)>,
}

pub struct OverclockHandle {
    tx: Sender<Command>,
    view: Arc<Mutex<OverclockView>>,
    seen: Option<(Option<ConnectionType>, Option<ControllerKind>)>,
}

impl OverclockHandle {
    pub fn spawn(hid: Arc<HidShared>) -> Self {
        let (tx, rx) = bounded::<Command>(8);
        let view = Arc::new(Mutex::new(OverclockView::default()));
        {
            let view = view.clone();
            // Thread détaché : il s'arrête avec le canal, sans retarder la fermeture.
            let _ = std::thread::Builder::new().name("overclock".into()).spawn(move || run(rx, view, hid));
        }
        Self { tx, view, seen: None }
    }

    pub fn view(&self) -> OverclockView {
        self.view.lock().map(|v| v.clone()).unwrap_or_default()
    }

    pub fn refresh(&self) {
        let _ = self.tx.try_send(Command::Probe);
    }

    pub fn apply(&self, target_hz: u32) {
        self.start(Command::Apply(target_hz), format!("Préparation de {target_hz} Hz…"));
    }

    pub fn revert(&self) {
        self.start(Command::Revert, "Retour à la valeur d'origine…".to_owned());
    }

    fn start(&self, cmd: Command, label: String) {
        if self.tx.try_send(cmd).is_ok() {
            set_view(&self.view, |v| {
                v.busy = Some(label);
                v.last = None;
            });
        }
    }

    /// Relance une sonde quand la manette apparaît, disparaît ou change de liaison.
    pub fn observe(&mut self, snap: Option<&ControllerSnapshot>) {
        let key = (snap.map(|s| s.device.connection), snap.map(|s| s.device.kind));
        if self.seen != Some(key) {
            self.seen = Some(key);
            self.refresh();
        }
    }
}

fn set_view(view: &Mutex<OverclockView>, f: impl FnOnce(&mut OverclockView)) {
    if let Ok(mut v) = view.lock() {
        f(&mut v);
    }
}

/// Rend la manette au thread HID quoi qu'il arrive.
struct ReleaseGuard<'a>(&'a HidShared);

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.0.release.store(false, Ordering::SeqCst);
    }
}

fn run(rx: Receiver<Command>, view: Arc<Mutex<OverclockView>>, hid: Arc<HidShared>) {
    #[cfg(windows)]
    let _com = super::sys::ComGuard::init();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::Probe => {
                let report = probe();
                set_view(&view, |v| v.report = Some(report));
            }
            Command::Apply(hz) => operate(&view, &hid, Some(hz)),
            Command::Revert => operate(&view, &hid, None),
        }
    }
}

fn operate(view: &Mutex<OverclockView>, hid: &HidShared, target: Option<u32>) {
    let report = probe();
    set_view(view, |v| v.report = Some(report.clone()));
    let result = match prepare(&report, target) {
        Err(done) => done,
        Ok(req) => {
            set_view(view, |v| v.busy = Some("Libération de la manette…".to_owned()));
            let guard = ReleaseGuard(hid);
            hid.release.store(true, Ordering::SeqCst);
            wait_released(hid);
            let label = if report.elevated {
                "Modification du pilote de la manette…"
            } else {
                "Autorisation administrateur demandée (fenêtre UAC)…"
            };
            set_view(view, |v| v.busy = Some(label.to_owned()));
            let res = helper::launch(&req);
            drop(guard);
            set_view(view, |v| v.busy = Some("Vérification…".to_owned()));
            // Laisse la manette réapparaître avant la nouvelle sonde.
            std::thread::sleep(Duration::from_millis(1500));
            match res {
                Ok(outcome) => (outcome.success(), outcome.message_fr()),
                Err(msg) => (false, msg),
            }
        }
    };
    let report = probe();
    set_view(view, |v| {
        v.report = Some(report);
        v.busy = None;
        v.last = Some(result);
    });
}

/// Requête à confier à l'aide, ou compte rendu immédiat (succès, message).
fn prepare(report: &ProbeReport, target: Option<u32>) -> Result<HelperRequest, (bool, String)> {
    let Some(node) = &report.node else {
        return Err((false, "Aucune DualSense branchée en USB : l'overclock ne fonctionne qu'en filaire.".to_owned()));
    };
    let instance_id = node.instance_id.clone();
    match target {
        None if !node.has_hidusbf_config() => {
            Err((true, "Déjà à la valeur d'origine : aucun réglage hidusbf sur cette manette.".to_owned()))
        }
        None => Ok(HelperRequest::Revert { instance_id }),
        Some(_) if report.service == ServiceState::Missing => Err((false, MSG_SERVICE_MISSING.to_owned())),
        Some(hz) => match node.speed {
            Some(speed) if b_interval_for(speed, hz).is_some() => Ok(HelperRequest::Apply { instance_id, target_hz: hz }),
            Some(_) => Err((false, format!("{hz} Hz n'est pas réalisable à la vitesse USB de cette manette."))),
            None => Err((
                false,
                format!(
                    "Vitesse USB de la manette inconnue ({}) : rebranchez-la puis réessayez.",
                    node.usb_error.as_deref().unwrap_or("lecture impossible")
                ),
            )),
        },
    }
}

/// Attend que le thread HID ait fermé la manette (3 s au plus).
fn wait_released(hid: &HidShared) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while hid.connection.load(Ordering::SeqCst) != CONN_NONE && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Le moteur audio ferme alors la sortie USB de la manette (boucle de 5 à 30 ms).
    std::thread::sleep(Duration::from_millis(300));
}
