// SPDX-License-Identifier: GPL-3.0-only
//! eframe glue: wraps shared [`UiState`] in the eframe `App` trait. Widget code
//! and actions live under `src/ui/` and `src/actions.rs`.

use std::time::Instant;

use eframe::egui;

use crate::platform::cli::{self, LaunchArg};
use crate::platform::single_instance;
use crate::ui::UiState;

pub struct QuacktailApp {
    state: UiState,
    ctx: egui::Context,
}

impl QuacktailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        single_instance::set_repaint_context(ctx.clone());
        Self {
            state: UiState::new(cc),
            ctx,
        }
    }

    /// Enables timing traces on stderr (see README `QUACKTAIL_TIMING`).
    pub fn enable_timing(&mut self, started: Instant) {
        self.state.enable_timing(started);
    }

    /// Opens command-line arguments (files, sessions, wildcard patterns).
    pub fn open_launch_args(&mut self, args: impl IntoIterator<Item = LaunchArg>) {
        cli::open_launch_args(&mut self.state, args);
    }
}

impl eframe::App for QuacktailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let pending = single_instance::take_pending();
        if !pending.is_empty() {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            for paths in pending {
                cli::open_launch_args(
                    &mut self.state,
                    paths.into_iter().map(cli::launch_arg_from_path),
                );
            }
        }
        self.state.frame(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.state.save(storage);
    }
}

impl Drop for QuacktailApp {
    fn drop(&mut self) {
        self.state.save_on_exit();
    }
}
