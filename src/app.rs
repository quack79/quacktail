// SPDX-License-Identifier: GPL-3.0-only
//! eframe glue: wraps shared [`UiState`] in the eframe `App` trait. Widget code
//! and actions live under `src/ui/` and `src/actions.rs`.

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;

use crate::ui::UiState;

pub struct QuacktailApp {
    state: UiState,
}

impl QuacktailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self {
            state: UiState::new(cc),
        }
    }

    /// Enables timing traces on stderr (see README `QUACKTAIL_TIMING`).
    pub fn enable_timing(&mut self, started: Instant) {
        self.state.enable_timing(started);
    }

    /// Opens each path as a tab at startup (CLI arguments).
    pub fn open_files(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.state.open_files(paths);
    }
}

impl eframe::App for QuacktailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.frame(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.state.save(storage);
    }
}
