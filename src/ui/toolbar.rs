// SPDX-License-Identifier: GPL-3.0-only
//! Toolbar buttons. Each button dispatches a registered action so shortcuts,
//! menus and the toolbar share one implementation.

use eframe::egui::{self, Ui};

use crate::actions::ActionRegistry;
use crate::config::ThemeMode;
use crate::ui::context_menu::action_hover_text;
use crate::ui::{find, tabs, theme, view, UiState};

/// Toolbar-only actions (future lane work) register here.
pub(crate) fn register(_registry: &mut ActionRegistry) {}

pub(crate) fn toolbar_ui(ui: &mut Ui, state: &mut UiState) {
    let follow = state.active_tab().is_some_and(|tab| tab.view.follow);
    let rules_open = state.show_highlight_editor;
    let theme_mode = state.theme_mode;

    let mut close_tab = false;
    let mut toggle_follow = false;
    let mut find_open = false;
    let mut goto_open = false;
    let mut rules = false;
    let mut toggle_theme = false;
    let find_hint = action_hover_text(state, find::OPEN_FIND, "Find in log");
    let goto_hint = action_hover_text(state, find::OPEN_GOTO, "Go to line");
    let theme_hint = action_hover_text(state, theme::TOGGLE_THEME, "Toggle dark/light theme");

    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                state.action_enabled(tabs::CLOSE_TAB),
                egui::Button::new("Close tab"),
            )
            .clicked()
        {
            close_tab = true;
        }
        ui.separator();
        let follow_text = if follow { "Follow: on" } else { "Follow: off" };
        if ui
            .add_enabled(
                state.action_enabled(view::TOGGLE_FOLLOW),
                egui::Button::new(follow_text).selected(follow),
            )
            .on_hover_text("Keep the view at the end of the log")
            .clicked()
        {
            toggle_follow = true;
        }
        if ui
            .add_enabled(
                state.action_enabled(find::OPEN_FIND),
                egui::Button::new("Find..."),
            )
            .on_hover_text(find_hint)
            .clicked()
        {
            find_open = true;
        }
        if ui
            .add_enabled(
                state.action_enabled(find::OPEN_GOTO),
                egui::Button::new("Go to line..."),
            )
            .on_hover_text(goto_hint)
            .clicked()
        {
            goto_open = true;
        }
        ui.separator();
        let rules_text = if rules_open {
            "Highlighting... (open)"
        } else {
            "Highlighting..."
        };
        if ui.button(rules_text).clicked() {
            rules = true;
        }
        let theme_text = match theme_mode {
            ThemeMode::Dark => "Theme: Dark",
            ThemeMode::Light => "Theme: Light",
            ThemeMode::System => "Theme: Follow system",
        };
        if ui.button(theme_text).on_hover_text(theme_hint).clicked() {
            toggle_theme = true;
        }
    });

    if close_tab {
        state.run_action(tabs::CLOSE_TAB);
    }
    if toggle_follow {
        state.run_action(view::TOGGLE_FOLLOW);
    }
    if find_open {
        state.run_action(find::OPEN_FIND);
    }
    if goto_open {
        state.run_action(find::OPEN_GOTO);
    }
    if rules {
        state.run_action(view::OPEN_HIGHLIGHT_EDITOR);
    }
    if toggle_theme {
        state.run_action(theme::TOGGLE_THEME);
    }
}
