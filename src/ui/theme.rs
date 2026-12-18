// SPDX-License-Identifier: GPL-3.0-only
//! Theme modes: Light, Dark and Follow system, plus View menu actions.
//!
//! The effective theme is resolved by egui: explicit modes pin it, while
//! `ThemeMode::System` follows the OS preference and updates while running.

use eframe::egui::{self, Key, Modifiers};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::config::ThemeMode;
use crate::ui::{Theme, UiState};

pub(crate) const SET_LIGHT: ActionId = ActionId("theme.light");
pub(crate) const SET_DARK: ActionId = ActionId("theme.dark");
pub(crate) const SET_SYSTEM: ActionId = ActionId("view.theme_system");
pub(crate) const TOGGLE_THEME: ActionId = ActionId("view.toggle_theme");

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: SET_LIGHT,
        label: "Light",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.set_theme_mode(ThemeMode::Light),
        menu: Some(
            MenuPlacement::new(Menu::View, 10)
                .checked(|state| state.theme_mode == ThemeMode::Light),
        ),
    });
    registry.register(Action {
        id: SET_DARK,
        label: "Dark",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.set_theme_mode(ThemeMode::Dark),
        menu: Some(
            MenuPlacement::new(Menu::View, 11).checked(|state| state.theme_mode == ThemeMode::Dark),
        ),
    });
    registry.register(Action {
        id: SET_SYSTEM,
        label: "Follow system",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.set_theme_mode(ThemeMode::System),
        menu: Some(
            MenuPlacement::new(Menu::View, 12)
                .checked(|state| state.theme_mode == ThemeMode::System),
        ),
    });
    registry.register(Action {
        id: TOGGLE_THEME,
        label: "Toggle theme",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::T)),
        enabled: |_| true,
        run: toggle_theme,
        menu: None,
    });
}

fn theme_preference(mode: ThemeMode) -> egui::ThemePreference {
    match mode {
        ThemeMode::Light => egui::ThemePreference::Light,
        ThemeMode::Dark => egui::ThemePreference::Dark,
        ThemeMode::System => egui::ThemePreference::System,
    }
}

/// Tells egui which theme preference to use; `System` tracks OS changes.
pub(crate) fn apply_mode(ctx: &egui::Context, mode: ThemeMode) {
    ctx.set_theme(theme_preference(mode));
}

/// The theme currently in effect, after resolving `System` against the OS.
pub(crate) fn effective_theme(ctx: &egui::Context) -> Theme {
    match ctx.theme() {
        egui::Theme::Dark => Theme::Dark,
        egui::Theme::Light => Theme::Light,
    }
}

fn toggle_theme(state: &mut UiState) {
    let next = match state.theme {
        Theme::Dark => ThemeMode::Light,
        Theme::Light => ThemeMode::Dark,
    };
    state.set_theme_mode(next);
}

impl UiState {
    pub(crate) fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
        apply_mode(&self.ctx, mode);
        self.theme = effective_theme(&self.ctx);
        self.settings.theme = mode;
        self.persist_settings();
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preferences_map_all_modes() {
        assert_eq!(
            theme_preference(ThemeMode::Light),
            egui::ThemePreference::Light
        );
        assert_eq!(
            theme_preference(ThemeMode::Dark),
            egui::ThemePreference::Dark
        );
        assert_eq!(
            theme_preference(ThemeMode::System),
            egui::ThemePreference::System
        );
    }

    #[test]
    fn follow_system_is_the_default_mode() {
        assert_eq!(ThemeMode::default(), ThemeMode::System);
    }
}
