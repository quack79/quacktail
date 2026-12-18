// SPDX-License-Identifier: GPL-3.0-only
//! Status bar: line count, indexing progress, size, encoding, gzip, follow and
//! error state of the active tab.

use eframe::egui::{self, Ui};

use crate::actions::ActionRegistry;
use crate::engine::encoding::{choice_label, ENCODING_CHOICES};
use crate::engine::EncodingKind;
use crate::ui::tabs::Tab;
use crate::ui::view::{PendingScroll, ROW_HEIGHT};
use crate::ui::{format_thousands, UiState};

/// Status-bar actions (future lane work) register here.
pub(crate) fn register(_registry: &mut ActionRegistry) {}

pub(crate) fn status_bar_ui(ui: &mut Ui, state: &mut UiState) {
    let Some(index) = state.active else {
        ui.horizontal(|ui| {
            ui.label("No file open");
            if let Some(note) = &state.status_note {
                ui.separator();
                ui.label(note);
            }
        });
        return;
    };

    let mut encoding_change: Option<Option<EncodingKind>> = None;
    ui.horizontal(|ui| {
        let Some(tab) = state.tabs.get(index) else {
            return;
        };
        let status = tab.log.status();
        if let Some(pattern) = tab.log.wildcard_pattern() {
            if status.waiting_for_files {
                ui.label(format!("Waiting for files matching {}", pattern.display()))
                    .on_hover_text(pattern.display().to_string());
                ui.separator();
            } else if let Some(current) = tab.log.current_file() {
                ui.label(format!(
                    "{} → {}",
                    pattern
                        .file_name()
                        .map(|name| name.to_string_lossy())
                        .unwrap_or_default(),
                    current
                        .file_name()
                        .map(|name| name.to_string_lossy())
                        .unwrap_or_default()
                ))
                .on_hover_text(current.display().to_string());
                ui.separator();
            }
        }
        if !status.waiting_for_files {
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
        }
        let forced = tab.log.forced_encoding();
        let selected_text = match forced {
            Some(kind) => kind.label().to_owned(),
            None => format!("Auto ({})", status.encoding.label()),
        };
        let _ = ui
            .scope(|ui| {
                egui::ComboBox::from_id_salt(("quacktail_encoding_picker", tab.id))
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        for choice in ENCODING_CHOICES {
                            let selected = forced == choice;
                            if ui
                                .selectable_label(selected, choice_label(choice))
                                .on_hover_text(if choice.is_none() {
                                    "Detect encoding from the file contents"
                                } else {
                                    "Reload this tab using the selected encoding"
                                })
                                .clicked()
                            {
                                encoding_change = Some(choice);
                            }
                        }
                    });
            })
            .response
            .on_hover_text("Encoding");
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
        if let Some(note) = &state.status_note {
            ui.separator();
            ui.label(note);
        }
    });

    if let Some(choice) = encoding_change {
        if let Some(tab) = state.tabs.get_mut(index) {
            if tab.log.forced_encoding() != choice {
                apply_encoding_choice(tab, choice);
                state.ctx.request_repaint();
            }
        }
    }
}

fn apply_encoding_choice(tab: &mut Tab, choice: Option<EncodingKind>) {
    let follow = tab.view.follow;
    let previous_count = tab.log.line_count();
    let top_row = if follow {
        0
    } else {
        (tab.view.last_offset_y / ROW_HEIGHT).round().max(0.0) as usize
    };
    tab.config.encoding = choice.map(|kind| kind.label().to_owned());
    tab.log.set_encoding(choice);
    tab.view.row_cache.clear();
    tab.view.highlight_row = None;
    if follow {
        tab.view.pending_scroll = Some(PendingScroll::Bottom);
    } else if previous_count > 0 {
        let new_count = tab.log.line_count().max(1);
        tab.view.pending_scroll = Some(PendingScroll::Line {
            index: top_row.min(new_count.saturating_sub(1)),
            fraction: 0.0,
        });
    }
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
