// SPDX-License-Identifier: GPL-3.0-only
//! Action registry: one descriptor per user command (menu item, toolbar button,
//! shortcut). UI modules register their own actions; the menu bar and keymap are
//! built from this registry, so a lane adds a command in its own file.

use eframe::egui::{self, Key, Modifiers};

use crate::ui::UiState;

/// Stable identifier for an action. Each UI module owns the constants for the
/// actions it registers (for example `tabs::CLOSE_TAB`), so adding a command
/// never edits a shared enum or match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActionId(pub &'static str);

/// Keyboard shortcut: an egui key plus modifiers. `Modifiers::COMMAND` is Ctrl
/// on Windows/Linux and Cmd on macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl Shortcut {
    pub const fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { modifiers, key }
    }

    fn consume(self, ctx: &egui::Context) -> bool {
        ctx.input_mut(|input| input.consume_key(self.modifiers, self.key))
    }
}

/// Top-level menu an action can appear under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    Edit,
    View,
    Window,
    Help,
}

impl Menu {
    pub const ALL: [Menu; 5] = [Menu::File, Menu::Edit, Menu::View, Menu::Window, Menu::Help];

    pub fn title(self) -> &'static str {
        match self {
            Menu::File => "File",
            Menu::Edit => "Edit",
            Menu::View => "View",
            Menu::Window => "Window",
            Menu::Help => "Help",
        }
    }
}

/// Where an action appears in the menu bar and how it is drawn there.
#[derive(Clone, Copy, Debug)]
pub struct MenuPlacement {
    pub menu: Menu,
    /// Sort key inside the menu (lower first).
    pub order: u16,
    /// Draw a separator before this item unless it is first in its menu.
    pub separator_before: bool,
    /// When set, render as a selectable label whose checked state comes from the
    /// predicate (for example the active theme).
    pub checked: Option<fn(&UiState) -> bool>,
}

impl MenuPlacement {
    pub fn new(menu: Menu, order: u16) -> Self {
        Self {
            menu,
            order,
            separator_before: false,
            checked: None,
        }
    }

    pub fn separator_before(mut self) -> Self {
        self.separator_before = true;
        self
    }

    pub fn checked(mut self, checked: fn(&UiState) -> bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

/// A user command: stable id, menu/toolbar label, optional shortcut, enabled
/// predicate and the function that runs it against shared [`UiState`].
#[derive(Clone, Copy)]
pub struct Action {
    pub id: ActionId,
    pub label: &'static str,
    pub shortcut: Option<Shortcut>,
    pub enabled: fn(&UiState) -> bool,
    pub run: fn(&mut UiState),
    /// Menu placement; `None` for toolbar-only or shortcut-only commands.
    pub menu: Option<MenuPlacement>,
}

/// All registered actions. Menus, shortcuts and toolbar buttons look actions up
/// by [`ActionId`]; modules never edit a central match statement.
#[derive(Default)]
pub struct ActionRegistry {
    actions: Vec<Action>,
}

impl ActionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&mut self, action: Action) {
        debug_assert!(
            self.actions.iter().all(|existing| existing.id != action.id),
            "duplicate action id: {:?}",
            action.id
        );
        self.actions.push(action);
    }

    /// Orders registered actions by menu then order key so menu rendering is a
    /// filtered pass with no per-frame sorting or allocation.
    pub(crate) fn sort_menus(&mut self) {
        self.actions.sort_by_key(|action| match action.menu {
            Some(placement) => (
                0u8,
                match placement.menu {
                    Menu::File => 0,
                    Menu::Edit => 1,
                    Menu::View => 2,
                    Menu::Window => 3,
                    Menu::Help => 4,
                },
                placement.order,
            ),
            None => (1u8, 0, 0),
        });
    }

    pub(crate) fn get(&self, id: ActionId) -> Option<&Action> {
        self.actions.iter().find(|action| action.id == id)
    }

    pub(crate) fn actions(&self) -> &[Action] {
        &self.actions
    }

    /// Consumes matching shortcuts and returns the actions that fired, in
    /// registration order. Disabled actions still consume their key but do not
    /// fire.
    pub(crate) fn consume_shortcuts(&self, ctx: &egui::Context, state: &UiState) -> Vec<ActionId> {
        let mut triggered = Vec::new();
        for action in &self.actions {
            let Some(shortcut) = action.shortcut else {
                continue;
            };
            if shortcut.consume(ctx) && (action.enabled)(state) {
                triggered.push(action.id);
            }
        }
        triggered
    }
}
