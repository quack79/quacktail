// SPDX-License-Identifier: GPL-3.0-only
//! Right-click context menu for the log view (C# `TailForm._contextMenuStrip`).
//!
//! Entries are looked up in the action registry so labels, enabled state and
//! shortcuts stay in one place; the caller runs the returned action after the
//! menu closes.

use eframe::egui::{self, Ui};

use crate::actions::{ActionId, Shortcut};
use crate::ui::{find, view, UiState};

/// Menu groups separated by separators, in C# context-menu order.
const GROUPS: &[&[ActionId]] = &[
    &[view::COPY, view::SELECT_ALL],
    &[
        find::OPEN_FIND,
        view::NEXT_HIGHLIGHT,
        view::PREVIOUS_HIGHLIGHT,
    ],
    &[
        view::TOGGLE_BOOKMARK,
        view::NEXT_BOOKMARK,
        view::PREVIOUS_BOOKMARK,
        view::CLEAR_BOOKMARKS,
    ],
    &[view::TOGGLE_PAUSE, view::CLEAR_LOG, view::REOPEN_FILE],
    &[
        view::OPEN_CONTAINING_FOLDER,
        view::COPY_PATH,
        view::VIEW_OPTIONS,
    ],
];

/// Draws the context menu contents and returns the chosen action, if any.
pub(crate) fn ui(ui: &mut Ui, state: &UiState) -> Option<ActionId> {
    let mut chosen = None;
    let mut shown_any = false;
    for group in GROUPS {
        let mut group_shown = false;
        for id in *group {
            let Some(action) = state.actions.get(*id) else {
                continue;
            };
            if !group_shown && shown_any {
                ui.separator();
            }
            group_shown = true;
            shown_any = true;
            let mut button = egui::Button::new(action.label);
            if let Some(shortcut) = action.shortcut {
                button = button.shortcut_text(shortcut_label(shortcut));
            }
            let enabled = (action.enabled)(state);
            if ui.add_enabled(enabled, button).clicked() {
                chosen = Some(*id);
                ui.close();
            }
        }
    }
    chosen
}

/// Formats a shortcut as menu text (`Ctrl+C`, `Shift+F2`, `Alt+Down`).
pub(crate) fn shortcut_label(shortcut: Shortcut) -> String {
    let modifiers = shortcut.modifiers;
    let mut parts: Vec<String> = Vec::new();
    if modifiers.command {
        parts.push(if cfg!(target_os = "macos") {
            "Cmd".to_owned()
        } else {
            "Ctrl".to_owned()
        });
    }
    if modifiers.ctrl && !modifiers.command {
        parts.push("Ctrl".to_owned());
    }
    if modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if modifiers.shift {
        parts.push("Shift".to_owned());
    }
    parts.push(shortcut.key.name().to_owned());
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Key, Modifiers};

    #[test]
    fn shortcut_labels_include_modifiers_and_key_names() {
        assert_eq!(
            shortcut_label(Shortcut::new(Modifiers::NONE, Key::F2)),
            "F2"
        );
        assert_eq!(
            shortcut_label(Shortcut::new(Modifiers::SHIFT, Key::F2)),
            "Shift+F2"
        );
        assert_eq!(
            shortcut_label(Shortcut::new(Modifiers::ALT, Key::ArrowDown)),
            "Alt+Down"
        );
        let copy = shortcut_label(Shortcut::new(Modifiers::COMMAND, Key::C));
        assert!(copy.ends_with("+C"));
        assert!(copy.starts_with("Ctrl") || copy.starts_with("Cmd"));
    }
}
