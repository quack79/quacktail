#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;
use quacktail_rs::app;

/// RGBA window icon decoded from the bundled 256×256 PNG at compile time.
fn window_icon() -> egui::IconData {
    match eframe::icon_data::from_png_bytes(include_bytes!("../assets/quacktail-256.png")) {
        Ok(icon) => icon,
        Err(err) => {
            eprintln!("warning: could not decode window icon: {err}");
            egui::IconData::default()
        }
    }
}

fn main() -> eframe::Result {
    let started = Instant::now();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("QuackTail (Rust prototype)")
            .with_inner_size([1650.0, 962.0])
            .with_min_inner_size([800.0, 500.0])
            .with_app_id("quacktail-rs")
            .with_icon(window_icon())
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // Any positional arguments are opened as tabs at startup.
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    eframe::run_native(
        "QuackTail (Rust prototype)",
        options,
        Box::new(move |cc| {
            let mut app = app::QuacktailApp::new(cc);
            if std::env::var_os("QUACKTAIL_TIMING").is_some() {
                app.enable_timing(started);
            }
            app.open_files(paths);
            Ok(Box::new(app))
        }),
    )
}
