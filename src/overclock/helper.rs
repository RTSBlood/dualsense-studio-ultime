//! Aide élevée : le même exécutable, relancé avec `--overclock-helper` (fenêtre UAC).
//! Elle n'ouvre aucune fenêtre, écrit un compte rendu JSON puis se termine.

use std::path::Path;

use super::{HelperCode, HelperOutcome, HelperRequest, HELPER_FLAG};

/// À appeler en tout début de `main` : Some(code de sortie) si l'exécutable a été lancé
/// en aide élevée, None pour un lancement normal de l'interface.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.first().map(String::as_str) != Some(HELPER_FLAG) {
        return None;
    }
    // Arguments invalides : pas de compte rendu (le chemin lui-même n'est pas fiable).
    let (outcome, report_path) = match HelperRequest::from_args(&args) {
        Ok((req, path)) => (execute(&req), Some(path)),
        Err(e) => (HelperOutcome::new(None, HelperCode::InvalidRequest).with_detail(e), None),
    };
    if let Some(path) = report_path {
        write_outcome(&path, &outcome);
    }
    Some(if outcome.success() { 0 } else { 1 })
}

fn execute(req: &HelperRequest) -> HelperOutcome {
    #[cfg(windows)]
    {
        super::sys::execute(req)
    }
    #[cfg(not(windows))]
    {
        HelperOutcome::new(Some(req), HelperCode::Unsupported)
    }
}

fn write_outcome(path: &Path, outcome: &HelperOutcome) {
    if let Ok(text) = serde_json::to_string(outcome) {
        let _ = std::fs::write(path, text);
    }
}

/// Lance l'aide (élevée si l'application ne l'est pas déjà) et attend son compte rendu.
/// Bloquant : à n'appeler que depuis le thread de travail de l'overclock.
pub fn launch(req: &HelperRequest) -> Result<HelperOutcome, String> {
    #[cfg(windows)]
    {
        /// Délai maximal laissé à l'aide, fenêtre UAC comprise.
        const HELPER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
        let path = std::env::temp_dir().join(format!("dualsense-studio-overclock-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let elevate = !super::sys::is_elevated();
        let exit = super::sys::run_helper_process(&req.to_args(&path), elevate, HELPER_TIMEOUT)
            .map_err(|e| e.message_fr())?;
        let outcome = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<HelperOutcome>(&t).ok());
        let _ = std::fs::remove_file(&path);
        outcome.ok_or_else(|| format!("L'aide administrateur s'est terminée (code {exit}) sans compte rendu."))
    }
    #[cfg(not(windows))]
    {
        Ok(HelperOutcome::new(Some(req), HelperCode::Unsupported))
    }
}
