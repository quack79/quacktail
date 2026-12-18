// SPDX-License-Identifier: GPL-3.0-only
//! Quick keyword bar: per-view keyword highlight and filtered line index.
//!
//! State lives in [`crate::config::ViewConfig`] (`quick_keyword`,
//! `quick_highlight`, `quick_highlight_color`, `quick_filter`,
//! `quick_inverse`) so it is saved per view and in sessions. The runtime
//! [`crate::filter::FilterIndex`] lives on the tab.

use std::time::Duration;

use eframe::egui::{self, Ui};

use crate::config::{HexColor, ViewConfig};
use crate::engine::LogFile;
use crate::filter::{FilterIndex, FilterSpec};
use crate::highlight::{self, HighlightedLine, Highlighter, LineStyle};
use crate::ui::tabs::Tab;
use crate::ui::{format_thousands, UiState};

/// Repaint cadence while a filter is building (progress updates).
const FILTER_BUILDING_REPAINT: Duration = Duration::from_millis(120);
/// Repaint cadence while following a filtered view; the filter worker follows
/// appended lines after the active log is polled.
const FILTER_FOLLOW_REPAINT: Duration = Duration::from_millis(250);

/// Draws the quick keyword row for the active tab.
pub(crate) fn toolbar_ui(ui: &mut Ui, state: &mut UiState) {
    let ctx = state.ctx.clone();
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let mut highlight_changed = false;
    let mut filter_changed = false;

    ui.horizontal(|ui| {
        ui.label("Keyword:");
        let response = ui.add(
            egui::TextEdit::singleline(&mut tab.config.quick_keyword)
                .id_salt(("quacktail_quick_keyword", tab.id))
                .desired_width(240.0)
                .hint_text("Quick keyword"),
        );
        if response.changed() {
            highlight_changed = true;
            if tab.config.quick_filter {
                filter_changed = true;
            }
        }
        if ui
            .checkbox(&mut tab.config.quick_highlight, "Highlight")
            .on_hover_text("Highlight quick keyword occurrences")
            .changed()
        {
            highlight_changed = true;
        }
        let mut rgb = tab.config.quick_highlight_rgb();
        if ui
            .color_edit_button_srgb(&mut rgb)
            .on_hover_text("Quick highlight colour")
            .changed()
        {
            tab.config.quick_highlight_color = Some(HexColor::new(rgb));
            highlight_changed = true;
        }
        if ui
            .checkbox(&mut tab.config.quick_filter, "Filter")
            .on_hover_text("Show only matching lines")
            .changed()
        {
            filter_changed = true;
        }
        if ui
            .checkbox(&mut tab.config.quick_inverse, "Invert")
            .on_hover_text("Show/highlight lines that do not match")
            .changed()
        {
            highlight_changed = true;
            if tab.config.quick_filter {
                filter_changed = true;
            }
        }

        if let Some(error) = &tab.filter_error {
            let color = ui.visuals().error_fg_color;
            ui.colored_label(color, error);
        } else if let Some(filter) = &tab.filter {
            if filter.is_building() {
                let percent = (filter.progress().clamp(0.0, 1.0) * 100.0).round() as u32;
                ui.add(
                    egui::ProgressBar::new(filter.progress().clamp(0.0, 1.0))
                        .desired_width(120.0)
                        .text(format!("Filtering… {percent}%")),
                );
            } else if let Some(error) = filter.error() {
                let color = ui.visuals().error_fg_color;
                ui.colored_label(color, error);
            } else {
                let rows = filter.len_up_to(tab.log.line_count());
                ui.label(format!("{} lines", format_thousands(rows)));
            }
        }
    });

    if filter_changed {
        rebuild_filter(tab);
        tab.view.row_cache.clear();
        ctx.request_repaint();
    }
    if highlight_changed {
        tab.view.row_cache.clear();
        ctx.request_repaint();
    }
}

/// Drops and rebuilds the tab's filter index from its quick settings. Leaves
/// `filter` as `None` when filtering is off, the keyword is empty, or the file
/// is still being indexed (retried by [`poll_filters`]).
pub(crate) fn rebuild_filter(tab: &mut Tab) {
    tab.filter = None;
    tab.filter_error = None;
    match start_filter(&tab.log, &tab.config) {
        Ok(Some(index)) => {
            index.set_paused(tab.view.paused);
            tab.filter = Some(index);
        }
        Ok(None) => {}
        Err(err) => tab.filter_error = Some(err),
    }
    // Display rows changed meaning, so row-indexed view state is stale.
    tab.view.selection.clear();
    tab.view.bookmarks.clear();
    tab.view.highlight_row = None;
    tab.view.row_cache.clear();
}

/// Starts a background filter index from `config`, or `Ok(None)` when quick
/// filtering is off or the keyword is empty.
pub(crate) fn start_filter(
    log: &LogFile,
    config: &ViewConfig,
) -> Result<Option<FilterIndex>, String> {
    if !config.quick_filter || config.quick_keyword.is_empty() {
        return Ok(None);
    }
    if log.is_indexing() {
        return Err("Filter unavailable while indexing".to_owned());
    }
    let spec = FilterSpec::keyword(config.quick_keyword.clone(), false, config.quick_inverse);
    FilterIndex::start(log, spec).map(Some).map_err(|err| {
        if err == "file is still indexing" {
            "Filter unavailable while indexing".to_owned()
        } else {
            err
        }
    })
}

/// Keeps filter indices in sync with the quick settings and file indexing.
pub(crate) fn poll_filters(tabs: &mut [Tab]) {
    for tab in tabs {
        sync_filter(tab);
    }
}

/// Synchronizes one tab's filter with its quick settings, the active log's
/// generation/Clear coordinate, indexing state and Pause state.
pub(crate) fn sync_filter(tab: &mut Tab) {
    let wanted = tab.config.quick_filter && !tab.config.quick_keyword.is_empty();
    if !wanted {
        if tab.filter.is_some() || tab.filter_error.is_some() {
            rebuild_filter(tab);
        }
        return;
    }
    if let Some(filter) = &tab.filter {
        filter.set_paused(tab.view.paused);
        if !filter.matches_log(&tab.log) {
            rebuild_filter(tab);
            return;
        }
    }
    if tab.filter.is_none() && !tab.log.is_indexing() {
        rebuild_filter(tab);
    }
}

/// Wakes the filter worker after the log was polled so appended lines are
/// picked up without waiting for its timer.
pub(crate) fn trigger_filter(tab: &Tab) {
    if let Some(filter) = &tab.filter {
        filter.trigger();
    }
}

/// Repaint cadence needed by active filters (build progress or follow while
/// filtered).
pub(crate) fn repaint_delay(tabs: &[Tab]) -> Option<Duration> {
    let mut delay: Option<Duration> = None;
    for tab in tabs {
        let Some(filter) = &tab.filter else {
            continue;
        };
        if filter.is_building() {
            return Some(FILTER_BUILDING_REPAINT);
        }
        if tab.view.follow {
            delay = Some(delay.map_or(FILTER_FOLLOW_REPAINT, |d: Duration| {
                d.min(FILTER_FOLLOW_REPAINT)
            }));
        }
    }
    delay
}

/// Display row count of the view: the filter map length when a filter is
/// active, otherwise the file's line count.
pub(crate) fn display_row_count(log_line_count: usize, filter: Option<&FilterIndex>) -> usize {
    filter.map_or(log_line_count, |filter| filter.len_up_to(log_line_count))
}

/// Maps a display row to its 0-based file line (identity without a filter).
pub(crate) fn display_to_file(
    filter: Option<&FilterIndex>,
    display_row: usize,
    log_line_count: usize,
) -> Option<usize> {
    match filter {
        Some(filter) => filter
            .display_to_file(display_row)
            .filter(|&file_row| file_row < log_line_count),
        None => (display_row < log_line_count).then_some(display_row),
    }
}

/// Maps a 0-based file line to its display row under the filter, or `None` when
/// the line is filtered out or outside the current log.
pub(crate) fn file_to_display(
    filter: Option<&FilterIndex>,
    file_line: usize,
    log_line_count: usize,
) -> Option<usize> {
    if file_line >= log_line_count {
        return None;
    }
    match filter {
        Some(filter) => filter.file_to_display(file_line),
        None => Some(file_line),
    }
}

/// Applies quick highlight (which takes priority over configured keyword
/// rules, as in C# `DrawSubItem`) around the configured highlighter. Counter
/// and alert activity still comes from the configured rules.
pub(crate) fn highlighted_line(
    config: &ViewConfig,
    highlighter: &Highlighter,
    line: &str,
) -> HighlightedLine {
    let mut highlighted = highlighter.highlight(line);
    if !config.quick_highlight || config.quick_keyword.is_empty() {
        return highlighted;
    }
    let contains = highlight::contains_keyword(line, &config.quick_keyword, false);
    if contains == config.quick_inverse {
        return highlighted;
    }
    let rgb = config.quick_highlight_rgb();
    highlighted.style = LineStyle {
        text_color: None,
        background: None,
        marker: Some(rgb),
    };
    highlighted.spans = if contains {
        highlight::keyword_spans(
            line,
            &config.quick_keyword,
            false,
            Some(highlight::contrast_color(rgb)),
            Some(rgb),
        )
    } else {
        Vec::new()
    };
    highlighted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeywordRule;
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempLog {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TempLog {
        fn new(contents: &str) -> TempLog {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "quacktail_quickbar_test_{}_{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("quick.log");
            fs::write(&path, contents).unwrap();
            TempLog { dir, path }
        }

        fn open(&self) -> crate::engine::LogFile {
            crate::engine::LogFile::open(&self.path).unwrap()
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn quick_config(keyword: &str) -> ViewConfig {
        ViewConfig {
            quick_keyword: keyword.to_string(),
            quick_highlight: true,
            quick_highlight_color: Some(HexColor::new([255, 255, 0])),
            ..ViewConfig::default()
        }
    }

    #[test]
    fn quick_highlight_overrides_configured_rule() {
        let highlighter = Highlighter::new(&[KeywordRule {
            keyword: "ERROR".into(),
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new([239, 83, 80])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        }]);
        let mut config = quick_config("needle");
        let hit = highlighted_line(&config, &highlighter, "ERROR a needle here");
        assert_eq!(hit.style.marker, Some([255, 255, 0]));
        assert_eq!(hit.style.text_color, None);
        assert_eq!(hit.spans.len(), 1);
        assert_eq!(hit.spans[0].range, 8..14);
        assert_eq!(hit.spans[0].background, Some([255, 255, 0]));
        assert_eq!(hit.spans[0].text_color, Some([0, 0, 0]));
        // Alert activity still comes from the configured rule.
        assert!(!hit.alert);

        config.quick_highlight = false;
        let hit = highlighted_line(&config, &highlighter, "ERROR a needle here");
        assert_eq!(hit.style.text_color, Some([239, 83, 80]));
    }

    #[test]
    fn quick_highlight_invert_marks_non_matching_lines() {
        let highlighter = Highlighter::defaults();
        let mut config = quick_config("needle");
        config.quick_inverse = true;
        let hit = highlighted_line(&config, &highlighter, "plain line");
        assert_eq!(hit.style.marker, Some([255, 255, 0]));
        assert!(hit.spans.is_empty());
        // Lines containing the keyword are not highlighted with invert on.
        let hit = highlighted_line(&config, &highlighter, "a needle");
        assert_eq!(hit.style, LineStyle::default());
    }

    #[test]
    fn quick_highlight_is_case_insensitive_and_merges_spans() {
        let highlighter = Highlighter::defaults();
        let config = quick_config("aa");
        let hit = highlighted_line(&config, &highlighter, "AAAA");
        assert_eq!(hit.spans.len(), 1);
        assert_eq!(hit.spans[0].range, 0..4);
    }

    #[test]
    fn filter_rebuilds_only_when_enabled() {
        let temp = TempLog::new("error one\nok two\nERROR three\n");
        let log = temp.open();
        let config = ViewConfig {
            quick_filter: true,
            quick_keyword: "error".into(),
            ..ViewConfig::default()
        };
        let filter = start_filter(&log, &config).unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while filter.is_building() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(filter.len(), 2);
        assert_eq!(display_row_count(log.line_count(), Some(&filter)), 2);
        assert_eq!(display_to_file(Some(&filter), 0, log.line_count()), Some(0));
        assert_eq!(display_to_file(Some(&filter), 1, log.line_count()), Some(2));

        let config = ViewConfig {
            quick_filter: false,
            ..config
        };
        assert!(start_filter(&log, &config).unwrap().is_none());
        assert_eq!(display_row_count(log.line_count(), None), 3);
        assert_eq!(display_to_file(None, 2, log.line_count()), Some(2));
        assert_eq!(display_to_file(None, 3, log.line_count()), None);
    }

    #[test]
    fn invert_filter_switches_spec() {
        let temp = TempLog::new("keep\ndrop\nkeep2\n");
        let log = temp.open();
        let config = ViewConfig {
            quick_filter: true,
            quick_keyword: "drop".into(),
            quick_inverse: true,
            ..ViewConfig::default()
        };
        let filter = start_filter(&log, &config).unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while filter.is_building() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(filter.len(), 2);
        assert_eq!(display_to_file(Some(&filter), 0, 3), Some(0));
        assert_eq!(display_to_file(Some(&filter), 1, 3), Some(2));
    }

    #[test]
    fn empty_keyword_or_disabled_filter_stays_none() {
        let temp = TempLog::new("a\nb\n");
        let log = temp.open();
        let config = ViewConfig {
            quick_filter: true,
            ..ViewConfig::default()
        };
        assert!(start_filter(&log, &config).unwrap().is_none());
        let config = ViewConfig {
            quick_keyword: "a".into(),
            quick_filter: false,
            ..ViewConfig::default()
        };
        assert!(start_filter(&log, &config).unwrap().is_none());
    }

    fn test_tab(log: crate::engine::LogFile, config: ViewConfig) -> Tab {
        let generation = log.reload_generation();
        let line_count = log.line_count();
        Tab {
            id: 1,
            path: PathBuf::new(),
            log,
            watcher: None,
            watch_generation: generation,
            view: crate::ui::view::ViewState::new(),
            find: crate::ui::find::FindState::default(),
            highlighter: Highlighter::new(&config.keywords),
            config,
            unread: false,
            warning: false,
            filter: None,
            filter_error: None,
            activity: crate::highlight::ActivityTracker::new(generation, line_count),
        }
    }

    fn wait_filter_idle(tab: &mut Tab) {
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

    #[test]
    fn clear_rebuilds_filter_map_and_drops_stale_rows() {
        let temp = TempLog::new("error old\ninfo old\n");
        let config = ViewConfig {
            quick_filter: true,
            quick_keyword: "error".into(),
            ..ViewConfig::default()
        };
        let mut tab = test_tab(temp.open(), config);
        poll_filters(std::slice::from_mut(&mut tab));
        wait_filter_idle(&mut tab);
        assert_eq!(
            display_row_count(tab.log.line_count(), tab.filter.as_ref()),
            1
        );

        tab.log.clear();
        poll_filters(std::slice::from_mut(&mut tab));
        wait_filter_idle(&mut tab);
        assert_eq!(tab.log.line_count(), 0);
        assert_eq!(display_row_count(0, tab.filter.as_ref()), 0);

        // A non-matching line appended after Clear must not appear at the old
        // match's display row.
        let mut file = OpenOptions::new().append(true).open(&temp.path).unwrap();
        file.write_all(b"info new\n").unwrap();
        file.flush().unwrap();
        assert!(tab.log.poll());
        trigger_filter(&tab);
        let deadline = Instant::now() + Duration::from_secs(5);
        while tab
            .filter
            .as_ref()
            .is_none_or(|filter| filter.source_lines() != 1)
        {
            assert!(
                Instant::now() < deadline,
                "filter did not scan the line appended after Clear"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            display_row_count(tab.log.line_count(), tab.filter.as_ref()),
            0
        );
    }

    #[test]
    fn paused_tab_filter_does_not_advance() {
        let temp = TempLog::new("error one\n");
        let config = ViewConfig {
            quick_filter: true,
            quick_keyword: "error".into(),
            ..ViewConfig::default()
        };
        let mut tab = test_tab(temp.open(), config);
        poll_filters(std::slice::from_mut(&mut tab));
        wait_filter_idle(&mut tab);
        assert_eq!(
            display_row_count(tab.log.line_count(), tab.filter.as_ref()),
            1
        );

        tab.view.paused = true;
        poll_filters(std::slice::from_mut(&mut tab));
        let mut file = OpenOptions::new().append(true).open(&temp.path).unwrap();
        file.write_all(b"error two\n").unwrap();
        file.flush().unwrap();
        trigger_filter(&tab);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(tab.filter.as_ref().unwrap().len(), 1);

        tab.view.paused = false;
        assert!(tab.log.poll());
        poll_filters(std::slice::from_mut(&mut tab));
        trigger_filter(&tab);
        let deadline = Instant::now() + Duration::from_secs(5);
        while display_row_count(tab.log.line_count(), tab.filter.as_ref()) != 2 {
            assert!(
                Instant::now() < deadline,
                "filter did not resume after unpausing"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
