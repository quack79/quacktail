// SPDX-License-Identifier: GPL-3.0-only
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;
use quacktail::app;
use quacktail::platform::logging;

/// RGBA window icon decoded from the bundled 256×256 PNG at compile time.
fn window_icon() -> egui::IconData {
    match eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/quacktail-256.png")) {
        Ok(icon) => icon,
        Err(err) => {
            eprintln!("warning: could not decode window icon: {err}");
            egui::IconData::default()
        }
    }
}

fn main() -> eframe::Result {
    logging::install_panic_hook();
    logging::info(&format!(
        "QuackTail {} starting",
        quacktail::platform::VERSION
    ));
    let started = Instant::now();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("QuackTail")
            .with_inner_size([1650.0, 962.0])
            .with_min_inner_size([800.0, 500.0])
            .with_app_id("QuackTail")
            .with_icon(window_icon())
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // Any positional arguments are opened as tabs at startup.
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let result = eframe::run_native(
        "QuackTail",
        options,
        Box::new(move |cc| {
            let mut app = app::QuacktailApp::new(cc);
            if std::env::var_os("QUACKTAIL_TIMING").is_some() {
                app.enable_timing(started);
            }
            app.open_files(paths);
            Ok(Box::new(app))
        }),
    );
    if let Err(error) = &result {
        logging::error(&format!("window failed: {error}"));
    }
    logging::info("QuackTail exiting");
    result
}
