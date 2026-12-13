//! DualSense Studio Ultime — banc de test DualSense / DualSense Edge, moteur
//! haptique audio à deux bandes et lecteur multimédia basé sur FFmpeg.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio;
mod config;
mod hid;
mod media;
mod overclock;
mod theme;
mod ui;

use eframe::egui;

fn main() {
    // Copie élevée lancée pour modifier le pilote de la manette : pas d'interface.
    if let Some(code) = overclock::run_from_args() {
        std::process::exit(code);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DualSense Studio Ultime")
            .with_inner_size([1480.0_f32, 940.0_f32])
            .with_min_inner_size([1100.0_f32, 700.0_f32])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "DualSense Studio Ultime",
        options,
        Box::new(|cc| Ok(Box::new(app::StudioApp::new(cc)))),
    ) {
        eprintln!("Erreur fatale de l'interface : {e}");
    }
}
