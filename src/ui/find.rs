// SPDX-License-Identifier: GPL-3.0-only
//! Find and go-to bars, background search polling, and their actions.

use std::time::Duration;

use eframe::egui::{self, Key, Modifiers, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::search::{self, SearchDirection, SearchJob, SearchQuery};
use crate::ui::tabs::Tab;
use crate::ui::view;
use crate::ui::{format_thousands, UiState};

pub(crate) const OPEN_FIND: ActionId = ActionId("find.open");
pub(crate) const OPEN_GOTO: ActionId = ActionId("find.goto");
pub(crate) const FIND_NEXT: ActionId = ActionId("find.next");
pub(crate) const FIND_PREVIOUS: ActionId = ActionId("find.previous");
/// Only repaint periodically while a search reports progress.
pub(crate) const SEARCH_REPAINT_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: OPEN_FIND,
        label: "Find",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::F)),
        enabled: |state| state.active.is_some(),
        run: |state| {
            if let Some(tab) = state.active_tab_mut() {
                open_find(tab);
            }
        },
        menu: Some(MenuPlacement::new(Menu::View, 40).separator_before()),
    });
    registry.register(Action {
        id: OPEN_GOTO,
        label: "Go to line",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::G)),
        enabled: |state| state.active.is_some(),
        run: |state| {
            if let Some(tab) = state.active_tab_mut() {
                open_goto(tab);
            }
        },
        menu: Some(MenuPlacement::new(Menu::View, 50)),
    });
    registry.register(Action {
        id: FIND_NEXT,
        label: "Find next",
        shortcut: Some(Shortcut::new(Modifiers::NONE, Key::F3)),
        enabled: |state| state.active.is_some(),
        run: |state| find_again(state, SearchDirection::Forward),
        menu: Some(MenuPlacement::new(Menu::View, 42)),
    });
    registry.register(Action {
        id: FIND_PREVIOUS,
        label: "Find previous",
        shortcut: Some(Shortcut::new(Modifiers::SHIFT, Key::F3)),
        enabled: |state| state.active.is_some(),
        run: |state| find_again(state, SearchDirection::Backward),
        menu: Some(MenuPlacement::new(Menu::View, 44)),
    });
}

fn find_again(state: &mut UiState, direction: SearchDirection) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    if tab.find.search.query.is_empty() {
        open_find(tab);
    } else {
        perform_search(tab, direction);
    }
}

pub(crate) struct SearchState {
    pub(crate) open: bool,
    pub(crate) query: String,
    pub(crate) match_case: bool,
    pub(crate) wrap: bool,
    pub(crate) focus_requested: bool,
    pub(crate) last_hit: Option<usize>,
    pub(crate) job: Option<SearchJob>,
    pub(crate) status: Option<String>,
    pub(crate) status_is_error: bool,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            match_case: false,
            wrap: true,
            focus_requested: false,
            last_hit: None,
            job: None,
            status: None,
            status_is_error: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct GotoState {
    pub(crate) open: bool,
    pub(crate) input: String,
    pub(crate) focus_requested: bool,
    pub(crate) error: Option<String>,
}

/// Per-tab find/go-to state.
#[derive(Default)]
pub(crate) struct FindState {
    pub(crate) search: SearchState,
    pub(crate) goto: GotoState,
}

pub(crate) fn open_find(tab: &mut Tab) {
    tab.find.search.open = true;
    tab.find.search.focus_requested = true;
}

pub(crate) fn open_goto(tab: &mut Tab) {
    tab.find.goto.open = true;
    tab.find.goto.focus_requested = true;
    tab.find.goto.error = None;
}

pub(crate) fn find_bar_ui(ui: &mut Ui, state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let mut close = false;
    let mut cancel_search = false;

    ui.horizontal(|ui| {
        ui.label("Find:");
        let response = ui.add(
            egui::TextEdit::singleline(&mut tab.find.search.query)
                .id_salt(("quacktail_find_query", tab.id))
                .desired_width(260.0)
                .hint_text("Text to find"),
        );
        if tab.find.search.focus_requested {
            response.request_focus();
            tab.find.search.focus_requested = false;
        }
        if response.changed() {
            tab.find.search.job = None;
            tab.find.search.last_hit = None;
            tab.find.search.status = None;
            tab.find.search.status_is_error = false;
        }
        if ui
            .checkbox(&mut tab.find.search.match_case, "Match case")
            .on_hover_text("Case sensitive")
            .changed()
        {
            tab.find.search.job = None;
            tab.find.search.last_hit = None;
            tab.find.search.status = None;
            tab.find.search.status_is_error = false;
        }
        if ui
            .checkbox(&mut tab.find.search.wrap, "Wrap")
            .on_hover_text("Wrap around at the start/end of the file")
            .changed()
        {
            tab.find.search.job = None;
            tab.find.search.last_hit = None;
            tab.find.search.status = None;
            tab.find.search.status_is_error = false;
        }

        let mut direction = None;
        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));
        if enter_pressed && (response.has_focus() || response.lost_focus()) {
            let backward = ui.input(|input| input.modifiers.shift);
            direction = Some(if backward {
                SearchDirection::Backward
            } else {
                SearchDirection::Forward
            });
            response.request_focus();
        }
        if ui.button("Prev").clicked() {
            direction = Some(SearchDirection::Backward);
        }
        if ui.button("Next").clicked() {
            direction = Some(SearchDirection::Forward);
        }
        if let Some(direction) = direction {
            perform_search(tab, direction);
        }

        if let Some(status) = &tab.find.search.status {
            let color = if tab.find.search.status_is_error {
                ui.visuals().error_fg_color
            } else if tab.find.search.last_hit.is_some() {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            ui.colored_label(color, status);
        }
        if ui.button("Close").clicked() {
            close = true;
        }
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            if tab.find.search.job.is_some() {
                cancel_search = true;
            } else {
                close = true;
            }
        }
    });

    if cancel_search {
        tab.find.search.job = None;
        tab.find.search.status = Some("Search cancelled".to_owned());
        tab.find.search.status_is_error = false;
    }
    if close {
        tab.find.search.job = None;
        tab.find.search.open = false;
    }
}

pub(crate) fn goto_bar_ui(ui: &mut Ui, state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let line_count = tab.log.line_count();
    let mut close = false;

    ui.horizontal(|ui| {
        ui.label("Go to line:");
        let response = ui.add(
            egui::TextEdit::singleline(&mut tab.find.goto.input)
                .id_salt(("quacktail_goto_input", tab.id))
                .desired_width(90.0)
                .hint_text("line #"),
        );
        if tab.find.goto.focus_requested {
            response.request_focus();
            tab.find.goto.focus_requested = false;
        }
        if response.changed() {
            tab.find.goto.error = None;
        }
        let mut submit = false;
        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));
        if enter_pressed && (response.has_focus() || response.lost_focus()) {
            submit = true;
        }
        if ui.button("Go").clicked() {
            submit = true;
        }
        if submit && tab.log.is_indexing() {
            tab.find.goto.error =
                Some("Still indexing this file; try again in a moment.".to_owned());
            response.request_focus();
        } else if submit {
            match search::parse_line_number(&tab.find.goto.input, line_count) {
                Some(line_index) => {
                    view::jump_to_line(tab, line_index, line_count);
                    tab.find.goto.open = false;
                    tab.find.goto.error = None;
                    tab.find.goto.input.clear();
                }
                None => {
                    tab.find.goto.error = Some(if line_count == 0 {
                        "This file has no lines.".to_owned()
                    } else {
                        format!(
                            "Enter a line number from 1 to {}.",
                            format_thousands(line_count)
                        )
                    });
                    response.request_focus();
                }
            }
        }
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            close = true;
        }
        if ui.button("Close").clicked() {
            close = true;
        }
    });

    if let Some(error) = &tab.find.goto.error {
        let color = ui.visuals().error_fg_color;
        ui.colored_label(color, error);
    }
    if close {
        tab.find.goto.open = false;
        tab.find.goto.error = None;
    }
}

pub(crate) fn poll_search_jobs(tabs: &mut [Tab]) {
    for tab in tabs {
        let Some(job) = tab.find.search.job.as_mut() else {
            continue;
        };
        let progress = job.progress();
        let outcome = job.try_finish();
        if let Some(outcome) = outcome {
            tab.find.search.job = None;
            let line_count = tab.log.line_count();
            match outcome.hit.filter(|&hit| hit < line_count) {
                Some(hit) => {
                    tab.find.search.last_hit = Some(hit);
                    tab.find.search.status_is_error = false;
                    let label = format!("Line {}", format_thousands(hit + 1));
                    tab.find.search.status = Some(if outcome.wrapped {
                        format!("{label} (wrapped)")
                    } else {
                        label
                    });
                    view::jump_to_line(tab, hit, line_count);
                }
                None => {
                    tab.find.search.last_hit = None;
                    tab.find.search.status = Some("Not found".to_owned());
                    tab.find.search.status_is_error = true;
                }
            }
        } else {
            let percent = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            tab.find.search.status = Some(format!("Searching… {percent}%"));
        }
    }
}

fn perform_search(tab: &mut Tab, direction: SearchDirection) {
    let search = &mut tab.find.search;
    // Cancel any in-flight search before validating the new one.
    search.job = None;
    if tab.log.is_indexing() {
        search.status = Some("Indexing in progress…".to_owned());
        search.status_is_error = false;
        return;
    }
    let query = SearchQuery {
        text: search.query.clone(),
        match_case: search.match_case,
    };
    if query.is_empty() {
        search.status = Some("Enter text to find".to_owned());
        search.status_is_error = false;
        return;
    }
    let line_count = tab.log.line_count();
    if line_count == 0 {
        search.status = Some("Not found".to_owned());
        search.status_is_error = true;
        search.last_hit = None;
        return;
    }

    let current = search.last_hit.filter(|&hit| hit < line_count);
    match SearchJob::start(&tab.log, query, current, line_count, direction, search.wrap) {
        Ok(job) => {
            search.job = Some(job);
            search.status = Some("Searching… 0%".to_owned());
            search.status_is_error = false;
        }
        Err(err) => {
            let still_indexing = err == "still indexing";
            search.status = Some(if still_indexing {
                "Indexing in progress…".to_owned()
            } else {
                err
            });
            search.status_is_error = !still_indexing;
        }
    }
}
