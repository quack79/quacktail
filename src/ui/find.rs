// SPDX-License-Identifier: GPL-3.0-only
//! Find and go-to bars, background search polling, and their actions.

use std::time::Duration;

use eframe::egui::{self, Key, Modifiers, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::engine::LogFile;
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

/// Coordinate space a search's line indices belong to: rotation/reload
/// generation and Clear offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchCoordinate {
    generation: u64,
    display_base: usize,
}

impl SearchCoordinate {
    fn of(log: &LogFile) -> Self {
        Self {
            generation: log.reload_generation(),
            display_base: log.display_base(),
        }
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
    pub(crate) coordinate: Option<SearchCoordinate>,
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
            coordinate: None,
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
                    if view::jump_to_file_line(tab, line_index, line_count) {
                        tab.find.goto.open = false;
                        tab.find.goto.error = None;
                        tab.find.goto.input.clear();
                    } else {
                        tab.find.goto.error = Some(format!(
                            "Line {} is hidden by the quick filter.",
                            format_thousands(line_index + 1)
                        ));
                        response.request_focus();
                    }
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
        let coordinate = SearchCoordinate::of(&tab.log);
        if tab.find.search.coordinate != Some(coordinate) {
            tab.find.search.job = None;
            tab.find.search.last_hit = None;
            tab.find.search.status = None;
            tab.find.search.status_is_error = false;
            tab.find.search.coordinate = Some(coordinate);
        }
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
                    if view::jump_to_file_line(tab, hit, line_count) {
                        tab.find.search.status = Some(if outcome.wrapped {
                            format!("{label} (wrapped)")
                        } else {
                            label
                        });
                    } else {
                        tab.find.search.status =
                            Some(format!("{label} is hidden by the quick filter"));
                    }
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
    let coordinate = SearchCoordinate::of(&tab.log);
    let search = &mut tab.find.search;
    // Cancel any in-flight search before validating the new one.
    search.job = None;
    if search.coordinate != Some(coordinate) {
        search.last_hit = None;
        search.status = None;
        search.status_is_error = false;
        search.coordinate = Some(coordinate);
    }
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
            search.coordinate = Some(coordinate);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ViewConfig;
    use crate::highlight::{ActivityTracker, Highlighter};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "quacktail-find-{tag}-{}-{}-{}.log",
            std::process::id(),
            id,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ))
    }

    fn test_tab(log: LogFile, config: ViewConfig) -> Tab {
        let generation = log.reload_generation();
        let line_count = log.line_count();
        Tab {
            id: 1,
            path: PathBuf::new(),
            log,
            watcher: None,
            watch_generation: generation,
            view: view::ViewState::new(),
            find: FindState::default(),
            highlighter: Highlighter::new(&config.keywords),
            config,
            unread: false,
            warning: false,
            filter: None,
            filter_error: None,
            activity: ActivityTracker::new(generation, line_count),
        }
    }

    fn wait_filter(tab: &mut Tab) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while tab
            .filter
            .as_ref()
            .is_some_and(|filter| filter.is_building())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(Instant::now() < deadline, "filter did not finish building");
        assert!(tab.filter.is_some(), "filter should be active");
    }

    /// Waits until the background search has produced its outcome but has not
    /// been polled into the UI state yet.
    fn wait_search_finished(tab: &mut Tab) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match tab.find.search.job.as_ref() {
                Some(job) if job.progress() >= 1.0 => {
                    std::thread::sleep(Duration::from_millis(20));
                    break;
                }
                Some(_) => {
                    assert!(Instant::now() < deadline, "search did not finish");
                    std::thread::sleep(Duration::from_millis(5));
                }
                None => break,
            }
        }
    }

    fn finish_search(tab: &mut Tab) {
        wait_search_finished(tab);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            poll_search_jobs(std::slice::from_mut(tab));
            if tab.find.search.job.is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "search did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn stale_search_results_are_discarded_after_clear_and_rotation() {
        // Clear changes the coordinate space (display_base).
        let path = temp_path("stale-clear");
        fs::write(&path, b"needle one\nother\n").unwrap();
        let log = LogFile::open(&path).unwrap();
        let mut tab = test_tab(log, ViewConfig::default());
        tab.find.search.query = "needle".into();
        perform_search(&mut tab, SearchDirection::Forward);
        wait_search_finished(&mut tab);
        assert!(tab.find.search.job.is_some());

        tab.log.clear();
        poll_search_jobs(std::slice::from_mut(&mut tab));
        assert!(tab.find.search.job.is_none());
        assert_eq!(tab.find.search.last_hit, None);
        assert_eq!(tab.find.search.status, None);
        assert!(!tab.find.search.status_is_error);
        assert_eq!(tab.view.highlight_row, None);
        assert!(!tab.view.selection.has_content());

        // Rotation changes the log generation while the old hit index still
        // exists in the replacement file.
        let path2 = temp_path("stale-rotate");
        fs::write(&path2, b"needle one\nother\n").unwrap();
        let log2 = LogFile::open(&path2).unwrap();
        let mut tab2 = test_tab(log2, ViewConfig::default());
        tab2.find.search.query = "needle".into();
        perform_search(&mut tab2, SearchDirection::Forward);
        wait_search_finished(&mut tab2);
        assert!(tab2.find.search.job.is_some());
        let old_generation = tab2.log.reload_generation();

        let moved = path2.with_extension("log.1");
        fs::rename(&path2, &moved).unwrap();
        fs::write(&path2, b"needle two\nother\n").unwrap();
        assert!(tab2.log.poll());
        assert_ne!(tab2.log.reload_generation(), old_generation);
        poll_search_jobs(std::slice::from_mut(&mut tab2));
        assert!(tab2.find.search.job.is_none());
        assert_eq!(tab2.find.search.last_hit, None);
        assert_eq!(tab2.find.search.status, None);
        assert_eq!(tab2.view.highlight_row, None);
        assert!(!tab2.view.selection.has_content());

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&path2);
        let _ = fs::remove_file(&moved);
    }

    #[test]
    fn find_jumps_to_translated_filtered_row_and_reports_hidden_hits() {
        let path = temp_path("filtered-jump");
        fs::write(&path, b"info\nneedle alpha\ninfo2\n").unwrap();
        let log = LogFile::open(&path).unwrap();
        let config = ViewConfig {
            quick_filter: true,
            quick_keyword: "needle".into(),
            ..ViewConfig::default()
        };
        let mut tab = test_tab(log, config);
        crate::ui::quickbar::poll_filters(std::slice::from_mut(&mut tab));
        wait_filter(&mut tab);
        assert_eq!(
            crate::ui::quickbar::display_row_count(tab.log.line_count(), tab.filter.as_ref()),
            1
        );

        tab.find.search.query = "needle".into();
        perform_search(&mut tab, SearchDirection::Forward);
        finish_search(&mut tab);
        assert_eq!(tab.find.search.last_hit, Some(1));
        assert_eq!(tab.find.search.status.as_deref(), Some("Line 2"));
        assert_eq!(tab.view.selection.focus_row(), Some(0));
        assert_eq!(tab.view.highlight_row, Some(0));

        // A hit on a line the filter hides is reported instead of jumping.
        let hidden_path = temp_path("hidden-hit");
        fs::write(&hidden_path, b"needle hidden\ninfo\n").unwrap();
        let hidden_log = LogFile::open(&hidden_path).unwrap();
        let hidden_config = ViewConfig {
            quick_filter: true,
            quick_keyword: "info".into(),
            ..ViewConfig::default()
        };
        let mut hidden = test_tab(hidden_log, hidden_config);
        crate::ui::quickbar::poll_filters(std::slice::from_mut(&mut hidden));
        wait_filter(&mut hidden);
        hidden.find.search.query = "needle".into();
        perform_search(&mut hidden, SearchDirection::Forward);
        finish_search(&mut hidden);
        assert_eq!(hidden.find.search.last_hit, Some(0));
        assert_eq!(
            hidden.find.search.status.as_deref(),
            Some("Line 1 is hidden by the quick filter")
        );
        assert_eq!(hidden.view.highlight_row, None);
        assert!(!hidden.view.selection.has_content());

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&hidden_path);
    }
}
