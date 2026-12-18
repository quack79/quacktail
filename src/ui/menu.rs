// SPDX-License-Identifier: GPL-3.0-only
//! Menu bar built from the action registry, plus the Quit action.

use eframe::egui::{self, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::ui::UiState;

pub(crate) const QUIT: ActionId = ActionId("file.quit");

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

/// Draws the menu bar from registered actions and returns the chosen action so
/// the caller runs it after the menu closes.
pub(crate) fn menu_bar_ui(ui: &mut Ui, state: &UiState) -> Option<ActionId> {
    let mut chosen = None;
    egui::Panel::top("quacktail_menu_bar").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            for menu in Menu::ALL {
                ui.menu_button(menu.title(), |ui| {
                    let mut first = true;
                    for action in state.actions.actions() {
                        let Some(placement) = action.menu else {
                            continue;
                        };
                        if placement.menu != menu {
                            continue;
                        }
                        if placement.separator_before && !first {
                            ui.separator();
                        }
                        first = false;
                        let clicked = if let Some(checked) = placement.checked {
                            ui.selectable_label(checked(state), action.label).clicked()
                        } else {
                            ui.add_enabled((action.enabled)(state), egui::Button::new(action.label))
                                .clicked()
                        };
                        if clicked {
                            chosen = Some(action.id);
                            ui.close();
                        }
                    }
                });
            }
        });
    });
    chosen
}
