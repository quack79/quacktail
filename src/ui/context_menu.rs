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

/// Formats a shortcut as menu text for this platform (`Cmd+C` on macOS,
/// `Ctrl+C` elsewhere; `Shift+F2`, `Alt+Down`).
pub(crate) fn shortcut_label(shortcut: Shortcut) -> String {
    shortcut_label_for(shortcut, cfg!(target_os = "macos"))
}

/// Platform-parameterised form of [`shortcut_label`] so both variants can be
/// tested on any host.
pub(crate) fn shortcut_label_for(shortcut: Shortcut, macos: bool) -> String {
    let modifiers = shortcut.modifiers;
    let mut parts: Vec<String> = Vec::new();
    if modifiers.command {
        parts.push(if macos { "Cmd" } else { "Ctrl" }.to_owned());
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

/// Formats the registered shortcut of `id` as platform menu text, or `None`
/// when the action is unregistered or has no shortcut.
pub(crate) fn action_shortcut_label(state: &UiState, id: ActionId) -> Option<String> {
    state
        .actions
        .get(id)
        .and_then(|action| action.shortcut)
        .map(shortcut_label)
}

/// Builds hover/help text with the action's shortcut in parentheses, e.g.
/// `Find in log (Cmd+F)` on macOS.
pub(crate) fn action_hover_text(state: &UiState, id: ActionId, text: &str) -> String {
    match action_shortcut_label(state, id) {
        Some(label) => format!("{text} ({label})"),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Key, Modifiers};

    #[test]
    fn shortcut_labels_include_modifiers_and_key_names() {
        assert_eq!(
            shortcut_label_for(Shortcut::new(Modifiers::NONE, Key::F2), true),
            "F2"
        );
        assert_eq!(
            shortcut_label_for(Shortcut::new(Modifiers::SHIFT, Key::F2), true),
            "Shift+F2"
        );
        assert_eq!(
            shortcut_label_for(Shortcut::new(Modifiers::ALT, Key::ArrowDown), true),
            "Alt+Down"
        );
    }

    #[test]
    fn shortcut_label_uses_cmd_on_macos_and_ctrl_elsewhere() {
        let copy = Shortcut::new(Modifiers::COMMAND, Key::C);
        let wildcard = Shortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::O);
        assert_eq!(shortcut_label_for(copy, true), "Cmd+C");
        assert_eq!(shortcut_label_for(wildcard, true), "Cmd+Shift+O");
        assert_eq!(shortcut_label_for(copy, false), "Ctrl+C");
        assert_eq!(shortcut_label_for(wildcard, false), "Ctrl+Shift+O");
        assert_eq!(
            shortcut_label_for(copy, cfg!(target_os = "macos")),
            shortcut_label(copy)
        );
    }

    #[test]
    fn command_modifier_matches_primary_modifier_on_each_platform() {
        let primary = if cfg!(target_os = "macos") {
            Modifiers::MAC_CMD | Modifiers::COMMAND
        } else {
            Modifiers::CTRL | Modifiers::COMMAND
        };
        assert!(primary.matches_logically(Modifiers::COMMAND));
        assert!(primary.matches_logically(Shortcut::new(Modifiers::COMMAND, Key::C).modifiers));
        assert!(!Modifiers::MAC_CMD.matches_logically(Modifiers::COMMAND));
    }
}
