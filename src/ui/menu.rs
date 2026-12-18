// SPDX-License-Identifier: GPL-3.0-only
//! Menu bar built from the action registry, the Recent submenu and Quit.

use std::path::Path;

use eframe::egui::{self, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::ui::context_menu::shortcut_label;
use crate::ui::UiState;

pub(crate) const QUIT: ActionId = ActionId("file.quit");
/// Sort key slot where the File > Recent submenu is inserted.
const RECENT_MENU_ORDER: u16 = 18;

/// Outcome of interacting with the menu bar (handled after the menu closes).
pub(crate) enum MenuChoice {
    Action(ActionId),
    OpenRecent(std::path::PathBuf),
    ClearRecent,
}

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: QUIT,
        label: "Quit",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        menu: Some(MenuPlacement::new(Menu::File, 30).separator_before()),
    });
}

/// Draws the menu bar from registered actions and returns the chosen item so
/// the caller runs it after the menu closes.
pub(crate) fn menu_bar_ui(ui: &mut Ui, state: &UiState) -> Option<MenuChoice> {
    let mut chosen = None;
    egui::Panel::top("quacktail_menu_bar").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            for menu in Menu::ALL {
                ui.menu_button(menu.title(), |ui| {
                    let mut first = true;
                    let mut recent_done = false;
                    for action in state.actions.actions() {
                        let Some(placement) = action.menu else {
                            continue;
                        };
                        if placement.menu != menu {
                            continue;
                        }
                        if menu == Menu::File
                            && !recent_done
                            && placement.order >= RECENT_MENU_ORDER
                        {
                            recent_done = true;
                            recent_submenu(ui, state, &mut chosen);
                        }
                        if placement.separator_before && !first {
                            ui.separator();
                        }
                        first = false;
                        let clicked = if let Some(checked) = placement.checked {
                            ui.selectable_label(checked(state), action.label).clicked()
                        } else {
                            let mut button = egui::Button::new(action.label);
                            if let Some(shortcut) = action.shortcut {
                                button = button.shortcut_text(shortcut_label(shortcut));
                            }
                            ui.add_enabled((action.enabled)(state), button).clicked()
                        };
                        if clicked {
                            chosen = Some(MenuChoice::Action(action.id));
                            ui.close();
                        }
                    }
                    if menu == Menu::File && !recent_done {
                        recent_submenu(ui, state, &mut chosen);
                    }
                });
            }
        });
    });
    chosen
}

/// Label for one Recent entry in the File > Recent submenu.
pub(crate) fn recent_label(index: usize, path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    if crate::session::is_session_file(path) {
        format!("{}. {} (session)", index + 1, name)
    } else {
        format!("{}. {}", index + 1, name)
    }
}

fn recent_submenu(ui: &mut Ui, state: &UiState, chosen: &mut Option<MenuChoice>) {
    ui.menu_button("Recent", |ui| {
        let recent = &state.settings.recent_files;
        if recent.is_empty() {
            ui.add_enabled(false, egui::Button::new("None"));
        } else {
            for (index, path) in recent.iter().enumerate() {
                let response = ui.button(recent_label(index, path));
                let response = response.on_hover_text(path.display().to_string());
                if response.clicked() {
                    *chosen = Some(MenuChoice::OpenRecent(path.clone()));
                    ui.close();
                }
            }
            ui.separator();
        }
        if ui
            .add_enabled(!recent.is_empty(), egui::Button::new("Clear Recent Files"))
            .clicked()
        {
            *chosen = Some(MenuChoice::ClearRecent);
            ui.close();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_labels_distinguish_sessions() {
        assert_eq!(recent_label(0, Path::new("/logs/app.log")), "1. app.log");
        assert_eq!(
            recent_label(2, Path::new("/logs/work.qtsession")),
            "3. work.qtsession (session)"
        );
    }
}
