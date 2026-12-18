// SPDX-License-Identifier: GPL-3.0-only
//! Status bar: line count, indexing progress, size, encoding, gzip, follow and
//! error state of the active tab.

use eframe::egui::Ui;

use crate::actions::ActionRegistry;
use crate::ui::{format_thousands, UiState};

/// Status-bar actions (future lane work) register here.
pub(crate) fn register(_registry: &mut ActionRegistry) {}

pub(crate) fn status_bar_ui(ui: &mut Ui, state: &UiState) {
    ui.horizontal(|ui| {
        let Some(tab) = state.active_tab() else {
            ui.label("No file open");
            return;
        };
        let status = tab.log.status();
        if status.indexing {
            ui.label(format!("Indexing… {:.0}%", status.index_progress * 100.0));
            ui.separator();
            ui.label(format!(
                "tail preview ({} lines)",
                format_thousands(status.line_count)
            ));
        } else {
            ui.label(format!("{} lines", format_thousands(status.line_count)));
        }
        ui.separator();
        ui.label(format_size(status.size_bytes));
        ui.separator();
        ui.label(status.encoding.label());
        if status.is_gzip {
            ui.separator();
            ui.label("gzip");
        }
        ui.separator();
        ui.label(if tab.view.follow {
            "Following: on"
        } else {
            "Following: off"
        });
        if let Some(error) = &status.error {
            ui.separator();
            let color = ui.visuals().error_fg_color;
            ui.colored_label(color, error);
        }
    });
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let size = bytes as f64;
    if size < KB {
        format!("{bytes} B")
    } else if size < MB {
        format!("{:.1} KB", size / KB)
    } else if size < GB {
        format!("{:.1} MB", size / MB)
    } else {
        format!("{:.2} GB", size / GB)
    }
}
