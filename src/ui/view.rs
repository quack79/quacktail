// SPDX-License-Identifier: GPL-3.0-only
//! Log view: virtualised rows, scroll/follow state, horizontal scrolling,
//! row galley cache, selection/copy, bookmarks, view commands and navigation
//! to highlighted lines.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, FontId, Galley, Key, Modifiers, Pos2, Rect, RichText, Sense, Ui, Vec2,
};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::bookmarks::{BookmarkStyle, Bookmarks};
use crate::highlight::{self, Highlighter, LineStyle};
use crate::selection::{self, Selection};
use crate::ui::context_menu::{action_shortcut_label, shortcut_label};
use crate::ui::quickbar;
use crate::ui::tabs::{self, Tab};
use crate::ui::{format_thousands, UiState};

pub(crate) const ROW_HEIGHT: f32 = 18.0;
/// Width of the coloured marker block at the left edge of a highlighted line.
const MARKER_WIDTH: f32 = 4.0;
/// Slack used when comparing the scroll position with the end of the content.
const BOTTOM_TOLERANCE: f32 = 4.0;
/// Cached row galleys are rebuilt after this many rendered frames as an atlas
/// safety net.
const ROW_CACHE_MAX_AGE: u64 = 120;
/// Lines fetched per chunk by background highlight navigation.
const HIGHLIGHT_SCAN_WINDOW: usize = 1024;
/// Repaint cadence while a highlight navigation scan runs in the background.
const HIGHLIGHT_REPAINT_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) const TOGGLE_FOLLOW: ActionId = ActionId("view.toggle_follow");
pub(crate) const OPEN_HIGHLIGHT_EDITOR: ActionId = ActionId("view.highlighting");
pub(crate) const COPY: ActionId = ActionId("edit.copy");
pub(crate) const SELECT_ALL: ActionId = ActionId("edit.select_all");
pub(crate) const TOGGLE_BOOKMARK: ActionId = ActionId("edit.bookmark_toggle");
pub(crate) const NEXT_BOOKMARK: ActionId = ActionId("edit.bookmark_next");
pub(crate) const PREVIOUS_BOOKMARK: ActionId = ActionId("edit.bookmark_previous");
pub(crate) const CLEAR_BOOKMARKS: ActionId = ActionId("edit.bookmark_clear");
pub(crate) const CLEAR_LOG: ActionId = ActionId("edit.clear");
pub(crate) const REOPEN_FILE: ActionId = ActionId("edit.reopen");
pub(crate) const TOGGLE_PAUSE: ActionId = ActionId("edit.pause");
pub(crate) const NEXT_HIGHLIGHT: ActionId = ActionId("edit.highlight_next");
pub(crate) const PREVIOUS_HIGHLIGHT: ActionId = ActionId("edit.highlight_previous");
pub(crate) const COPY_PATH: ActionId = ActionId("edit.copy_path");
pub(crate) const OPEN_CONTAINING_FOLDER: ActionId = ActionId("edit.open_folder");
/// View Options action id owned by the view options dialog; the context menu
/// shows it once that action is registered.
pub(crate) const VIEW_OPTIONS: ActionId = ActionId("view.options");

fn toggle_follow(state: &mut UiState) {
    if let Some(tab) = state.active_tab_mut() {
        tab.view.follow = !tab.view.follow;
        tab.view.auto_resume = tab.view.follow;
        if tab.view.follow {
            tab.view.pending_scroll = Some(PendingScroll::Bottom);
        }
    }
}

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: TOGGLE_FOLLOW,
        label: "Follow",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: toggle_follow,
        menu: None,
    });
    registry.register(Action {
        id: OPEN_HIGHLIGHT_EDITOR,
        label: "Highlighting...",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.show_highlight_editor = true,
        menu: Some(MenuPlacement::new(Menu::View, 30).separator_before()),
    });
    registry.register(Action {
        id: COPY,
        label: "Copy",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::C)),
        enabled: selection_available,
        run: copy_selection,
        menu: Some(MenuPlacement::new(Menu::Edit, 10)),
    });
    registry.register(Action {
        id: SELECT_ALL,
        label: "Select All",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::A)),
        enabled: select_all_enabled,
        run: select_all,
        menu: Some(MenuPlacement::new(Menu::Edit, 20)),
    });
    registry.register(Action {
        id: NEXT_HIGHLIGHT,
        label: "Goto Next Highlight",
        shortcut: Some(Shortcut::new(Modifiers::ALT, Key::ArrowDown)),
        enabled: highlight_nav_enabled,
        run: |state| start_highlight_nav(state, true),
        menu: Some(MenuPlacement::new(Menu::Edit, 40)),
    });
    registry.register(Action {
        id: PREVIOUS_HIGHLIGHT,
        label: "Goto Previous Highlight",
        shortcut: Some(Shortcut::new(Modifiers::ALT, Key::ArrowUp)),
        enabled: highlight_nav_enabled,
        run: |state| start_highlight_nav(state, false),
        menu: Some(MenuPlacement::new(Menu::Edit, 41)),
    });
    registry.register(Action {
        id: TOGGLE_PAUSE,
        label: "Pause Window",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: toggle_pause,
        menu: Some(
            MenuPlacement::new(Menu::Edit, 50)
                .separator_before()
                .checked(|state| state.active_tab().is_some_and(|tab| tab.view.paused)),
        ),
    });
    registry.register(Action {
        id: REOPEN_FILE,
        label: "Reopen File",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::R)),
        enabled: |state| state.active.is_some(),
        run: reopen_file,
        menu: Some(MenuPlacement::new(Menu::Edit, 60)),
    });
    registry.register(Action {
        id: CLEAR_LOG,
        label: "Clear",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::L)),
        enabled: |state| state.active.is_some(),
        run: clear_log,
        menu: Some(MenuPlacement::new(Menu::Edit, 61)),
    });
    registry.register(Action {
        id: TOGGLE_BOOKMARK,
        label: "Toggle Bookmark",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::F2)),
        enabled: |state| state.active.is_some(),
        run: toggle_bookmark,
        menu: Some(MenuPlacement::new(Menu::Edit, 70).separator_before()),
    });
    registry.register(Action {
        id: NEXT_BOOKMARK,
        label: "Next Bookmark",
        shortcut: Some(Shortcut::new(Modifiers::NONE, Key::F2)),
        enabled: |state| state.active.is_some(),
        run: |state| navigate_bookmark(state, true),
        menu: Some(MenuPlacement::new(Menu::Edit, 71)),
    });
    registry.register(Action {
        id: PREVIOUS_BOOKMARK,
        label: "Previous Bookmark",
        shortcut: Some(Shortcut::new(Modifiers::SHIFT, Key::F2)),
        enabled: |state| state.active.is_some(),
        run: |state| navigate_bookmark(state, false),
        menu: Some(MenuPlacement::new(Menu::Edit, 72)),
    });
    registry.register(Action {
        id: CLEAR_BOOKMARKS,
        label: "Clear Bookmarks",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: clear_bookmarks,
        menu: Some(MenuPlacement::new(Menu::Edit, 73)),
    });
    registry.register(Action {
        id: COPY_PATH,
        label: "Copy as Path",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: copy_path,
        menu: None,
    });
    registry.register(Action {
        id: OPEN_CONTAINING_FOLDER,
        label: "Open Containing Folder",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: open_containing_folder,
        menu: None,
    });
}

fn selection_available(state: &UiState) -> bool {
    !state.ctx.text_edit_focused()
        && state
            .active_tab()
            .is_some_and(|tab| tab.view.selection.has_content())
}

fn select_all_enabled(state: &UiState) -> bool {
    !state.ctx.text_edit_focused()
        && state
            .active_tab()
            .is_some_and(|tab| tab.log.line_count() > 0)
}

fn highlight_nav_enabled(state: &UiState) -> bool {
    !state.ctx.text_edit_focused() && state.active.is_some()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PendingScroll {
    Bottom,
    Line { index: usize, fraction: f32 },
}

/// Background search for the next/previous line matching a highlight rule.
struct HighlightSearchJob {
    receiver: mpsc::Receiver<Option<usize>>,
    progress: Arc<AtomicUsize>,
    total: usize,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HighlightSearchJob {
    fn start(tab: &Tab, forward: bool) -> Result<Self, String> {
        let line_count = tab.log.line_count();
        let reader = tab.log.clone_for_search()?;
        let rules = tab.config.keywords.clone();
        let current = tab.view.selection.focus_row();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicUsize::new(0));
        let thread_cancel = Arc::clone(&cancel);
        let thread_progress = Arc::clone(&progress);
        let spawned = std::thread::Builder::new()
            .name("quacktail-highlight-nav".to_owned())
            .spawn(move || {
                let highlighter = Highlighter::new(&rules);
                let found = scan_highlight_matches(
                    reader,
                    &highlighter,
                    forward,
                    current,
                    line_count,
                    &thread_cancel,
                    &thread_progress,
                );
                let _ = sender.send(found);
            });
        match spawned {
            Ok(thread) => Ok(Self {
                receiver,
                progress,
                total: line_count.max(1),
                cancel,
                thread: Some(thread),
            }),
            Err(err) => Err(format!("Could not start highlight search: {err}")),
        }
    }

    fn progress_fraction(&self) -> f32 {
        (self.progress.load(Ordering::Relaxed) as f32 / self.total as f32).clamp(0.0, 1.0)
    }

    fn try_finish(&mut self) -> Option<Option<usize>> {
        match self.receiver.try_recv() {
            Ok(found) => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                Some(found)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                Some(None)
            }
        }
    }

    fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HighlightSearchJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn scan_highlight_matches(
    mut reader: crate::engine::LogFile,
    highlighter: &Highlighter,
    forward: bool,
    current: Option<usize>,
    line_count: usize,
    cancel: &AtomicBool,
    progress: &AtomicUsize,
) -> Option<usize> {
    let mut scanned = 0usize;
    if forward {
        let start = current.map_or(0, |row| row.saturating_add(1).min(line_count));
        for (from, to) in [(start, line_count), (0, start)] {
            if from >= to {
                continue;
            }
            if let Some(found) = scan_forward_range(
                &mut reader,
                highlighter,
                from,
                to,
                cancel,
                progress,
                &mut scanned,
            ) {
                return Some(found);
            }
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
        }
    } else {
        let split = current.unwrap_or(0).min(line_count);
        for (from, to) in [(0, split), (split, line_count)] {
            if from >= to {
                continue;
            }
            if let Some(found) = scan_backward_range(
                &mut reader,
                highlighter,
                from,
                to,
                cancel,
                progress,
                &mut scanned,
            ) {
                return Some(found);
            }
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
        }
    }
    None
}

fn scan_forward_range(
    reader: &mut crate::engine::LogFile,
    highlighter: &Highlighter,
    from: usize,
    to: usize,
    cancel: &AtomicBool,
    progress: &AtomicUsize,
    scanned: &mut usize,
) -> Option<usize> {
    let mut position = from;
    while position < to {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let count = (to - position).min(HIGHLIGHT_SCAN_WINDOW);
        let lines = reader.lines(position, count);
        if lines.is_empty() {
            break;
        }
        let got = lines.len();
        for (offset, line) in lines.iter().enumerate() {
            if highlighter.matches_any(line) {
                *scanned += offset + 1;
                progress.store(*scanned, Ordering::Relaxed);
                return Some(position + offset);
            }
        }
        position += got;
        *scanned += got;
        progress.store(*scanned, Ordering::Relaxed);
    }
    None
}

fn scan_backward_range(
    reader: &mut crate::engine::LogFile,
    highlighter: &Highlighter,
    from: usize,
    to: usize,
    cancel: &AtomicBool,
    progress: &AtomicUsize,
    scanned: &mut usize,
) -> Option<usize> {
    let mut end = to;
    while end > from {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let start = end.saturating_sub(HIGHLIGHT_SCAN_WINDOW).max(from);
        let lines = reader.lines(start, end - start);
        if lines.is_empty() {
            break;
        }
        let got = lines.len();
        for (offset, line) in lines.iter().enumerate().rev() {
            if highlighter.matches_any(line) {
                *scanned += got - offset;
                progress.store(*scanned, Ordering::Relaxed);
                return Some(start + offset);
            }
        }
        end = start;
        *scanned += got;
        progress.store(*scanned, Ordering::Relaxed);
    }
    None
}

/// Per-tab log view state.
pub(crate) struct ViewState {
    pub(crate) follow: bool,
    /// False after the user explicitly turned Follow off; prevents scroll-to-bottom
    /// from silently turning it back on.
    pub(crate) auto_resume: bool,
    pub(crate) highlight_row: Option<usize>,
    pub(crate) pending_scroll: Option<PendingScroll>,
    pub(crate) last_offset_y: f32,
    /// Viewport height (excluding scroll bars) used for bottom/follow offsets.
    pub(crate) last_viewport_h: f32,
    pub(crate) row_cache: RowCache,
    /// Selected lines or inline word.
    pub(crate) selection: Selection,
    /// Per-tab bookmarks (cleared on reload/Clear).
    pub(crate) bookmarks: Bookmarks,
    /// Pause stops polling this tab until unpaused.
    pub(crate) paused: bool,
    /// `LogFile::reload_generation()` last seen; a change clears selection,
    /// bookmarks and caches (rotation, Reopen).
    seen_generation: u64,
    highlight_job: Option<HighlightSearchJob>,
}

impl ViewState {
    pub(crate) fn new() -> Self {
        Self {
            follow: true,
            auto_resume: true,
            highlight_row: None,
            pending_scroll: Some(PendingScroll::Bottom),
            last_offset_y: 0.0,
            last_viewport_h: 0.0,
            row_cache: RowCache::default(),
            selection: Selection::default(),
            bookmarks: Bookmarks::default(),
            paused: false,
            seen_generation: u64::MAX,
            highlight_job: None,
        }
    }

    fn reset_for_reload(&mut self, generation: u64) {
        self.seen_generation = generation;
        self.selection.clear();
        self.bookmarks.clear();
        self.highlight_row = None;
        self.row_cache.clear();
        if let Some(mut job) = self.highlight_job.take() {
            job.cancel();
        }
    }
}

#[derive(PartialEq)]
struct RowMeta {
    pixels_per_point: f32,
    font_image_size: [usize; 2],
    digits: usize,
    /// First character of the horizontal slice laid out into row galleys.
    slice_start: usize,
    /// Maximum number of characters laid out per row in the horizontal slice.
    slice_chars: usize,
    show_line_numbers: bool,
    default_text_color: Color32,
    gutter_color: Color32,
    bookmark_text: Color32,
    bookmark_background: Color32,
}

struct CachedRow {
    line: String,
    chars: usize,
    /// Laid-out horizontal slice of the line text (`slice_start..`).
    galley: Arc<Galley>,
    /// Laid-out gutter line number (right aligned with trailing space).
    number: Option<Arc<Galley>>,
    /// Whole-line colours and left-edge marker (keyword or bookmark).
    style: LineStyle,
}

#[derive(Default)]
pub(crate) struct RowCache {
    meta: Option<RowMeta>,
    rows: HashMap<usize, CachedRow>,
    last_frame: Option<u64>,
    /// Galley laid out every frame to notice egui rebuilding its font atlas/cache.
    font_canary: Option<Arc<Galley>>,
}

impl RowCache {
    pub(crate) fn clear(&mut self) {
        self.rows.clear();
        self.meta = None;
        self.last_frame = None;
        self.font_canary = None;
    }

    fn prepare(
        &mut self,
        meta: RowMeta,
        visible: std::ops::Range<usize>,
        frame: u64,
        font_canary: &Arc<Galley>,
    ) {
        let stale = self
            .last_frame
            .is_none_or(|last| frame.wrapping_sub(last) > ROW_CACHE_MAX_AGE);
        // Cached galleys point into egui's font atlas; if egui recreated its font
        // state (new atlas/options), the canary galley is a fresh allocation.
        let fonts_rebuilt = self
            .font_canary
            .as_ref()
            .is_none_or(|previous| !Arc::ptr_eq(previous, font_canary));
        if stale || fonts_rebuilt || self.meta.as_ref() != Some(&meta) {
            self.rows.clear();
        }
        self.meta = Some(meta);
        self.last_frame = Some(frame);
        self.font_canary = Some(Arc::clone(font_canary));
        self.rows.retain(|row, _| visible.contains(row));
    }
}

/// Jumps the view to display row `line_index` (0-based in the visible view),
/// selecting it and following when it is the last line.
pub(crate) fn jump_to_line(tab: &mut Tab, line_index: usize, line_count: usize) {
    tab.view.highlight_row = Some(line_index);
    tab.view.selection.click(line_index, false);
    let is_last = line_index + 1 >= line_count;
    tab.view.follow = is_last;
    tab.view.auto_resume = true;
    tab.view.pending_scroll = Some(if is_last {
        PendingScroll::Bottom
    } else {
        PendingScroll::Line {
            index: line_index,
            fraction: 1.0 / 3.0,
        }
    });
}

/// Jumps to a 0-based file line, translating it to its filtered display row
/// when a quick filter is active. Returns `false` when the line is filtered out.
pub(crate) fn jump_to_file_line(tab: &mut Tab, file_line: usize, file_line_count: usize) -> bool {
    let Some(display_row) =
        quickbar::file_to_display(tab.filter.as_ref(), file_line, file_line_count)
    else {
        return false;
    };
    let display_count = row_count(tab);
    if display_row >= display_count {
        return false;
    }
    jump_to_line(tab, display_row, display_count);
    true
}

/// Number of display rows in the view (filtered rows when a quick filter is
/// active).
fn row_count(tab: &Tab) -> usize {
    quickbar::display_row_count(tab.log.line_count(), tab.filter.as_ref())
}

/// File line index for display `row`, or `None` when it is filtered out.
fn row_file_index(tab: &Tab, row: usize) -> Option<usize> {
    quickbar::display_to_file(tab.filter.as_ref(), row, tab.log.line_count())
}

/// Displayed line number (1-based, including Clear's offset) for a display row.
fn row_line_number(tab: &Tab, row: usize) -> Option<usize> {
    row_file_index(tab, row).map(|file_row| tab.log.display_base() + file_row + 1)
}

/// Selects `row` and scrolls it into view; leaves follow on only when it is the
/// last line.
fn show_row(tab: &mut Tab, row: usize, line_count: usize) {
    tab.view.highlight_row = None;
    tab.view.selection.click(row, false);
    let is_last = row + 1 >= line_count;
    tab.view.follow = is_last;
    tab.view.auto_resume = true;
    tab.view.pending_scroll = Some(if is_last {
        PendingScroll::Bottom
    } else {
        PendingScroll::Line {
            index: row,
            fraction: 1.0 / 3.0,
        }
    });
}

fn select_all(state: &mut UiState) {
    if let Some(tab) = state.active_tab_mut() {
        let line_count = tab.log.line_count();
        tab.view.selection.select_all(line_count);
        state.ctx.request_repaint();
    }
}

fn copy_selection(state: &mut UiState) {
    let Some(index) = state.active else {
        return;
    };
    let Some(tab) = state.tabs.get_mut(index) else {
        return;
    };
    let mut copied: Option<(String, Option<String>)> = None;
    if let Some(word) = tab.view.selection.word().cloned() {
        let line = row_file_index(tab, word.row).and_then(|file_row| tab.log.line(file_row));
        if let Some(line) = line {
            if let Some(text) = selection::copy_word_text(&line, &word) {
                copied = Some((text, None));
            }
        }
    }
    if copied.is_none() {
        if let Some(range) = tab.view.selection.line_range() {
            let line_count = row_count(tab);
            let start = *range.start();
            let last = (*range.end()).min(line_count.saturating_sub(1));
            if start <= last {
                let Tab { log, filter, .. } = tab;
                let result = copy_display_range(log, filter.as_ref(), start, last);
                if !result.text.is_empty() {
                    let status = result.capped.then(|| {
                        format!(
                            "Copied {} of {} lines (selection capped)",
                            format_thousands(result.lines),
                            format_thousands(result.total_lines)
                        )
                    });
                    copied = Some((result.text, status));
                }
            }
        }
    }
    if let Some((text, status)) = copied {
        state.ctx.copy_text(text);
        state.status_note = status.or_else(|| Some("Copied selection".to_owned()));
    }
}

/// Copies inclusive display rows `start..=last` (bounded to that selection).
fn copy_display_range(
    log: &mut crate::engine::LogFile,
    filter: Option<&crate::filter::FilterIndex>,
    start: usize,
    last: usize,
) -> selection::CopyResult {
    let log_line_count = log.line_count();
    selection::copy_lines(
        start,
        last.saturating_add(1),
        selection::LINE_SEPARATOR,
        selection::MAX_COPY_LINES,
        selection::MAX_COPY_BYTES,
        |at, count| {
            if filter.is_some() {
                (at..at.saturating_add(count))
                    .filter_map(|row| {
                        let file_row = quickbar::display_to_file(filter, row, log_line_count)?;
                        log.line(file_row)
                    })
                    .collect()
            } else {
                log.lines(at, count)
            }
        },
    )
}

fn toggle_bookmark(state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let line_count = row_count(tab);
    let Some(row) = tab.view.selection.focus_row().or(tab.view.highlight_row) else {
        state.status_note = Some("Select a line to bookmark".to_owned());
        return;
    };
    if row >= line_count {
        return;
    }
    let added = tab.view.bookmarks.toggle(row);
    tab.view.row_cache.clear();
    let number = row_line_number(tab, row).unwrap_or(row + 1);
    state.status_note = Some(if added {
        format!("Bookmarked line {}", format_thousands(number))
    } else {
        format!("Removed bookmark on line {}", format_thousands(number))
    });
    state.ctx.request_repaint();
}

fn navigate_bookmark(state: &mut UiState, forward: bool) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let line_count = row_count(tab);
    if tab.view.bookmarks.is_empty() {
        state.status_note = Some("No bookmarks".to_owned());
        return;
    }
    let current = tab.view.selection.focus_row();
    let target = if forward {
        tab.view.bookmarks.next(current)
    } else {
        tab.view.bookmarks.previous(current)
    };
    let valid = target.filter(|&row| row < line_count);
    match valid {
        Some(row) => {
            let number = row_line_number(tab, row).unwrap_or(row + 1);
            show_row(tab, row, line_count);
            state.status_note = Some(format!("Line {}", format_thousands(number)));
            state.ctx.request_repaint();
        }
        None => {
            tab.view.bookmarks.clear();
            tab.view.row_cache.clear();
            state.status_note = Some("No bookmarks".to_owned());
            state.ctx.request_repaint();
        }
    }
}

fn clear_bookmarks(state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    tab.view.bookmarks.clear();
    tab.view.row_cache.clear();
    state.status_note = Some("Bookmarks cleared".to_owned());
    state.ctx.request_repaint();
}

fn toggle_pause(state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    tab.view.paused = !tab.view.paused;
    let paused = tab.view.paused;
    if let Some(filter) = &tab.filter {
        filter.set_paused(paused);
    }
    if !paused {
        // Catch up immediately: the poll loop skips paused tabs.
        if tab.view.follow {
            tab.view.pending_scroll = Some(PendingScroll::Bottom);
        }
    }
    state.force_poll = !paused;
    state.status_note = if paused {
        Some("Paused".to_owned())
    } else {
        None
    };
    if !paused {
        state.ctx.request_repaint();
    }
}

fn clear_log(state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    tab.log.clear();
    quickbar::rebuild_filter(tab);
    tab.view.selection.clear();
    tab.view.bookmarks.clear();
    tab.view.highlight_row = None;
    tab.view.row_cache.clear();
    if let Some(mut job) = tab.view.highlight_job.take() {
        job.cancel();
    }
    if tab.view.follow {
        tab.view.pending_scroll = Some(PendingScroll::Bottom);
    }
    state.status_note = Some("Cleared".to_owned());
    state.ctx.request_repaint();
}

fn reopen_file(state: &mut UiState) {
    let ctx = state.ctx.clone();
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    tab.log.reload();
    let generation = tab.log.reload_generation();
    tab.view.reset_for_reload(generation);
    tab.view.follow = true;
    tab.view.auto_resume = true;
    tab.view.pending_scroll = Some(PendingScroll::Bottom);
    tab.watcher = tabs::create_log_watcher(&tab.path, &ctx);
    tab.watch_generation = generation;
    let message = match &tab.log.status().error {
        Some(error) => format!("Reopen failed: {error}"),
        None => "Reopened".to_owned(),
    };
    state.status_note = Some(message);
    ctx.request_repaint();
}

fn copy_path(state: &mut UiState) {
    let path = {
        let Some(tab) = state.active_tab_mut() else {
            return;
        };
        tab.path.display().to_string()
    };
    state.status_note = Some("Copied path".to_owned());
    state.ctx.copy_text(path);
}

#[cfg(target_os = "windows")]
fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    let mut arg = std::ffi::OsString::from("/select,");
    arg.push(path.as_os_str());
    std::process::Command::new("explorer")
        .arg(arg)
        .spawn()
        .map(|_| ())
}

#[cfg(target_os = "macos")]
fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn()
        .map(|_| ())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    std::process::Command::new("xdg-open")
        .arg(folder)
        .spawn()
        .map(|_| ())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
fn reveal_in_file_manager(_path: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening the containing folder is not supported on this platform",
    ))
}

fn open_containing_folder(state: &mut UiState) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    let error = reveal_in_file_manager(&tab.path).err();
    if let Some(error) = error {
        let message = format!("Could not open containing folder: {error}");
        state.status_note = Some(message);
    }
}

fn start_highlight_nav(state: &mut UiState, forward: bool) {
    let Some(tab) = state.active_tab_mut() else {
        return;
    };
    if tab.log.is_indexing() {
        state.status_note = Some("Indexing in progress…".to_owned());
        return;
    }
    if tab.filter.is_some() {
        state.status_note = Some("Clear the quick filter to navigate highlights".to_owned());
        return;
    }
    let line_count = row_count(tab);
    if line_count == 0 {
        state.status_note = Some("No highlighted lines found".to_owned());
        return;
    }
    if let Some(mut job) = tab.view.highlight_job.take() {
        job.cancel();
    }
    match HighlightSearchJob::start(tab, forward) {
        Ok(job) => {
            tab.view.highlight_job = Some(job);
            state.status_note = Some("Searching highlights… 0%".to_owned());
            state.ctx.request_repaint();
        }
        Err(error) => {
            state.status_note = Some(if error == "still indexing" {
                "Indexing in progress…".to_owned()
            } else {
                error
            });
        }
    }
}

fn poll_highlight_job(state: &mut UiState, index: usize) {
    let Some(tab) = state.tabs.get_mut(index) else {
        return;
    };
    let Some(job) = tab.view.highlight_job.as_mut() else {
        return;
    };
    let outcome = job.try_finish();
    if let Some(found) = outcome {
        tab.view.highlight_job = None;
        let line_count = tab.log.line_count();
        match found.filter(|&row| row < line_count) {
            Some(row) => {
                let number = row + tab.log.display_base() + 1;
                show_row(tab, row, line_count);
                state.status_note = Some(format!("Line {}", format_thousands(number)));
            }
            None => {
                state.status_note = Some("No highlighted lines found".to_owned());
            }
        }
        state.ctx.request_repaint();
    } else if let Some(job) = tab.view.highlight_job.as_ref() {
        let percent = (job.progress_fraction() * 100.0).round() as u32;
        state.status_note = Some(format!("Searching highlights… {percent}%"));
        state.ctx.request_repaint_after(HIGHLIGHT_REPAINT_INTERVAL);
    }
}

#[derive(Clone, Copy)]
struct ViewGeometry {
    inner: Rect,
    offset: Vec2,
    gutter_width: f32,
    char_width: f32,
    line_count: usize,
}

impl ViewGeometry {
    /// Maps a pointer position to `(row, char_index)` inside the rendered log
    /// view, or `None` outside the visible rows.
    fn cell_at(&self, position: Pos2) -> Option<(usize, usize)> {
        if self.line_count == 0
            || position.y < self.inner.top()
            || position.y >= self.inner.bottom()
            || position.x < self.inner.left()
            || position.x >= self.inner.right()
        {
            return None;
        }
        let row = ((position.y - self.inner.top() + self.offset.y) / ROW_HEIGHT).floor();
        if row < 0.0 {
            return None;
        }
        let row = (row as usize).min(self.line_count - 1);
        let text_origin = self.inner.left() + self.gutter_width - self.offset.x;
        let char_index = ((position.x - text_origin) / self.char_width)
            .floor()
            .max(0.0) as usize;
        Some((row, char_index))
    }
}

pub(crate) fn central_ui(ui: &mut Ui, state: &mut UiState) {
    if state.tabs.is_empty() {
        let open_shortcut = action_shortcut_label(state, tabs::OPEN_FILE)
            .unwrap_or_else(|| shortcut_label(Shortcut::new(Modifiers::COMMAND, Key::O)));
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new(format!(
                    "File > Open... ({open_shortcut}) to open a log file"
                ))
                .size(16.0),
            );
        });
        return;
    }

    let Some(index) = state.active else {
        return;
    };
    let Some(tab_id) = state.tabs.get(index).map(|tab| tab.id) else {
        return;
    };

    poll_highlight_job(state, index);

    // Interaction surface for the view. Registered before the scroll area so
    // scroll-bar interactions (which are added inside the scroll area) win the
    // hit test; painted row widgets only sense hover, so clicks, double-clicks
    // and right-clicks land here.
    let view_rect = ui.available_rect_before_wrap();
    let view_id = ui.make_persistent_id(("quacktail_log_view", tab_id));
    let view_response = ui.interact(view_rect, view_id, Sense::click());
    if let Some(hex) = state
        .tabs
        .get(index)
        .and_then(|tab| tab.config.colors.background)
    {
        ui.painter().rect_filled(
            view_rect.intersect(ui.clip_rect()),
            0.0,
            Color32::from_rgb(hex.0[0], hex.0[1], hex.0[2]),
        );
    }

    let geometry = {
        let Some(tab) = state.tabs.get_mut(index) else {
            return;
        };
        let generation = tab.log.reload_generation();
        if tab.view.seen_generation != generation {
            tab.view.reset_for_reload(generation);
        }
        quickbar::sync_filter(tab);
        let bookmark_style = BookmarkStyle::from_config(&tab.config.bookmarks);
        let bookmark_text = rgb_color(bookmark_style.text);
        let bookmark_background = rgb_color(bookmark_style.background);
        let font_id = FontId::new(
            crate::ui::view_options::display_font_size(tab.config.font.size),
            crate::ui::view_options::display_font_family(tab.config.font.family.as_deref()),
        );
        let custom_text_color = tab.config.colors.text;
        let frame = state.frame;

        let Tab {
            id,
            log,
            view,
            highlighter,
            config,
            filter,
            ..
        } = tab;
        let ViewState {
            follow,
            auto_resume,
            highlight_row,
            pending_scroll,
            last_offset_y,
            last_viewport_h,
            row_cache,
            selection,
            bookmarks,
            ..
        } = view;

        let display_base = log.display_base();
        let file_line_count = log.line_count();
        let line_count = quickbar::display_row_count(file_line_count, filter.as_ref());
        let show_line_numbers = !log.is_indexing();
        let hit_row = highlight_row.filter(|&row| row < line_count);
        let following = *follow;

        // Use the current frame's available height, so panel changes (find bar,
        // goto bar, error banner, window resize) do not look like the user
        // scrolled up. Prefer the viewport height measured last frame (it
        // excludes the scroll bars), so following pins the last row above any
        // horizontal scroll bar.
        let available_viewport_h = ui.available_height().max(ROW_HEIGHT);
        let viewport_h = if *last_viewport_h > 0.0 {
            *last_viewport_h
        } else {
            available_viewport_h
        };
        let total_height = line_count as f32 * ROW_HEIGHT;
        let bottom_offset = (total_height - viewport_h).max(0.0);
        let user_scrolled_up = ui.input(|input| input.smooth_scroll_delta.y < 0.0);

        let pending = pending_scroll.take();
        let programmatic_scroll = pending.is_some();
        let forced_offset = if let Some(pending) = pending {
            match pending {
                PendingScroll::Bottom => Some(bottom_offset),
                PendingScroll::Line { index, fraction } => {
                    if line_count == 0 {
                        Some(0.0)
                    } else {
                        let index = index.min(line_count - 1);
                        Some((index as f32 * ROW_HEIGHT - viewport_h * fraction).max(0.0))
                    }
                }
            }
        } else if following {
            Some(bottom_offset)
        } else {
            None
        };

        let char_width = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(&font_id, '0'));
        let char_width = if char_width > 0.5 { char_width } else { 7.5 };
        let digits = (display_base + file_line_count).max(1).to_string().len();
        let gutter_width = (digits as f32 * char_width + 16.0).max(44.0);
        // Width of the number + one space prefix when numbers are drawn in the
        // same monospace galley as the line text.
        let number_prefix_width = if show_line_numbers {
            (digits + 1) as f32 * char_width
        } else {
            0.0
        };

        let dark_mode = ui.visuals().dark_mode;
        let default_text_color = custom_text_color.map_or_else(
            || ui.visuals().text_color(),
            |hex| Color32::from_rgb(hex.0[0], hex.0[1], hex.0[2]),
        );
        let gutter_color = ui.visuals().weak_text_color();
        let hit_background = hit_row_color(dark_mode);
        // Layout one known glyph per frame; egui's galley cache returns the same
        // allocation until it rebuilds its fonts, which invalidates cached rows.
        let font_canary = ui.ctx().fonts_mut(|fonts| {
            fonts.layout_no_wrap("0".to_owned(), font_id.clone(), default_text_color)
        });

        let scroll_output = ui
            .scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut area = egui::ScrollArea::both()
                    .id_salt(("quacktail_log_scroll", *id))
                    .auto_shrink([false, false]);
                if let Some(offset) = forced_offset {
                    area = area.vertical_scroll_offset(offset);
                }
                area.show_viewport(ui, |ui, viewport| {
                    ui.set_height(total_height);
                    let mut min_row = (viewport.min.y / ROW_HEIGHT).floor() as usize;
                    let mut max_row = (viewport.max.y / ROW_HEIGHT).ceil() as usize + 1;
                    if max_row > line_count {
                        let diff = max_row.saturating_sub(min_row);
                        max_row = line_count;
                        min_row = line_count.saturating_sub(diff);
                    }
                    let row_range = min_row..max_row;
                    let lines: Vec<(usize, String)> = if let Some(filter) = filter.as_ref() {
                        row_range
                            .clone()
                            .filter_map(|row| {
                                let file_row =
                                    quickbar::display_to_file(Some(filter), row, file_line_count)?;
                                log.display_line(file_row).map(|line| (file_row, line))
                            })
                            .collect()
                    } else {
                        log.display_lines(row_range.start, row_range.len())
                            .into_iter()
                            .enumerate()
                            .map(|(offset, line)| (row_range.start + offset, line))
                            .collect()
                    };
                    let viewport_rect = ui.clip_rect();
                    let view_width = viewport.width();
                    let text_view_width = (view_width - gutter_width).max(0.0);
                    let offset_x = viewport.min.x.max(0.0);
                    // Lay out only the visible horizontal slice of each line: a
                    // 1 MB line stays a short galley at any scroll offset.
                    let slice_start = (offset_x / char_width).floor().max(0.0) as usize;
                    let slice_chars = (text_view_width / char_width).ceil().max(0.0) as usize + 2;
                    ui.set_min_width(view_width);
                    let meta = RowMeta {
                        pixels_per_point: ui.ctx().pixels_per_point(),
                        font_image_size: ui.ctx().fonts(|fonts| fonts.font_image_size()),
                        digits,
                        slice_start,
                        slice_chars,
                        show_line_numbers,
                        default_text_color,
                        gutter_color,
                        bookmark_text,
                        bookmark_background,
                    };
                    row_cache.prepare(meta, row_range.clone(), frame, &font_canary);

                    let y_min = ui.max_rect().top() + min_row as f32 * ROW_HEIGHT;
                    let y_max = ui.max_rect().top() + max_row as f32 * ROW_HEIGHT;
                    let content_rect =
                        Rect::from_x_y_ranges(ui.max_rect().x_range(), y_min..=y_max);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                        for (offset, (file_row, line)) in lines.into_iter().enumerate() {
                            let row = row_range.start + offset;
                            let cached_chars = row_cache
                                .rows
                                .get(&row)
                                .and_then(|cached| (cached.line == line).then_some(cached.chars));
                            let chars = cached_chars.unwrap_or_else(|| display_char_count(&line));
                            let row_width =
                                view_width.max(gutter_width + chars as f32 * char_width);
                            let (rect, response) = ui.allocate_exact_size(
                                Vec2::new(row_width, ROW_HEIGHT),
                                Sense::hover(),
                            );
                            if cached_chars.is_none() {
                                let bookmarked = bookmarks.contains(row);
                                let line_number = display_base + file_row + 1;
                                let (galley, style) = if bookmarked {
                                    let style = LineStyle {
                                        text_color: Some(bookmark_style.text),
                                        background: Some(bookmark_style.background),
                                        marker: Some(bookmark_style.background),
                                    };
                                    let galley = layout_slice_galley(
                                        ui.ctx(),
                                        &line,
                                        &font_id,
                                        &style,
                                        &[],
                                        slice_start,
                                        slice_chars,
                                        default_text_color,
                                    );
                                    (galley, style)
                                } else {
                                    let highlighted =
                                        quickbar::highlighted_line(config, highlighter, &line);
                                    let galley = layout_slice_galley(
                                        ui.ctx(),
                                        &line,
                                        &font_id,
                                        &highlighted.style,
                                        &highlighted.spans,
                                        slice_start,
                                        slice_chars,
                                        default_text_color,
                                    );
                                    (galley, highlighted.style)
                                };
                                let number = show_line_numbers.then(|| {
                                    let number =
                                        format!("{:>width$} ", line_number, width = digits);
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(
                                        &number,
                                        0.0,
                                        egui::TextFormat {
                                            font_id: font_id.clone(),
                                            color: gutter_color,
                                            ..Default::default()
                                        },
                                    );
                                    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
                                });
                                row_cache.rows.insert(
                                    row,
                                    CachedRow {
                                        line,
                                        chars,
                                        galley,
                                        number,
                                        style,
                                    },
                                );
                            }
                            let cached = row_cache
                                .rows
                                .get(&row)
                                .expect("row cache entry was inserted above");
                            // Only rows laid out by the viewport window get an
                            // AccessKit node: the full 10M-row log is never exposed.
                            response.widget_info(|| {
                                let label = if show_line_numbers {
                                    format!(
                                        "Line {}: {}",
                                        format_thousands(display_base + file_row + 1),
                                        cached.line
                                    )
                                } else {
                                    cached.line.clone()
                                };
                                egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label)
                            });

                            let gutter_right =
                                (viewport_rect.left() + gutter_width).min(viewport_rect.right());
                            let row_visible = rect.intersect(viewport_rect);
                            if row_visible.is_positive() {
                                let text_area = Rect::from_min_max(
                                    egui::pos2(gutter_right, row_visible.top()),
                                    egui::pos2(viewport_rect.right(), row_visible.bottom()),
                                );
                                let selected = selection.is_row_selected(row);
                                if let Some(background) = cached.style.background {
                                    if !selected {
                                        ui.painter().rect_filled(
                                            text_area,
                                            0.0,
                                            rgb_color(background),
                                        );
                                    }
                                }
                                if hit_row == Some(row) && !selected {
                                    ui.painter().rect_filled(text_area, 0.0, hit_background);
                                }
                                if selected {
                                    let base = ui.visuals().selection.bg_fill;
                                    let selection_bg = Color32::from_rgba_unmultiplied(
                                        base.r(),
                                        base.g(),
                                        base.b(),
                                        150,
                                    );
                                    ui.painter().rect_filled(text_area, 0.0, selection_bg);
                                }
                                if let Some(marker) = cached.style.marker {
                                    let marker_right =
                                        (viewport_rect.left() + MARKER_WIDTH).min(gutter_right);
                                    let marker_rect = Rect::from_min_max(
                                        egui::pos2(viewport_rect.left(), row_visible.top()),
                                        egui::pos2(marker_right, row_visible.bottom()),
                                    );
                                    ui.painter()
                                        .rect_filled(marker_rect, 0.0, rgb_color(marker));
                                }
                            }

                            let text_origin_x = rect.left() + gutter_width;
                            if let Some(word) = selection.word() {
                                if word.row == row && row_visible.is_positive() {
                                    let line_len = cached.line.len();
                                    let mut start_byte = word.range.start.min(line_len);
                                    while start_byte > 0
                                        && !cached.line.is_char_boundary(start_byte)
                                    {
                                        start_byte -= 1;
                                    }
                                    let mut end_byte = word.range.end.min(line_len);
                                    while end_byte > start_byte
                                        && !cached.line.is_char_boundary(end_byte)
                                    {
                                        end_byte -= 1;
                                    }
                                    if start_byte < end_byte {
                                        let start_char = cached.line[..start_byte].chars().count();
                                        let end_char = cached.line[..end_byte].chars().count();
                                        let x0 = (text_origin_x + start_char as f32 * char_width)
                                            .max(gutter_right);
                                        let x1 = (text_origin_x + end_char as f32 * char_width)
                                            .min(viewport_rect.right());
                                        if x1 > x0 {
                                            let word_rect = Rect::from_min_max(
                                                egui::pos2(x0, row_visible.top()),
                                                egui::pos2(x1, row_visible.bottom()),
                                            );
                                            let bg = ui.visuals().selection.bg_fill;
                                            ui.painter()
                                                .with_clip_rect(viewport_rect)
                                                .rect_filled(word_rect, 0.0, bg);
                                        }
                                    }
                                }
                            }

                            if let Some(number) = &cached.number {
                                let gutter_clip = Rect::from_min_max(
                                    viewport_rect.min,
                                    egui::pos2(gutter_right, viewport_rect.bottom()),
                                );
                                let number_painter = ui.painter().with_clip_rect(gutter_clip);
                                let number_x =
                                    viewport_rect.left() + gutter_width - number_prefix_width;
                                let position = egui::pos2(number_x, rect.center().y);
                                let aligned =
                                    Align2::LEFT_CENTER.anchor_size(position, number.size());
                                number_painter.galley(
                                    aligned.min,
                                    Arc::clone(number),
                                    default_text_color,
                                );
                            }

                            let text_clip = Rect::from_min_max(
                                egui::pos2(gutter_right, viewport_rect.top()),
                                viewport_rect.max,
                            )
                            .intersect(viewport_rect);
                            let row_painter = ui.painter().with_clip_rect(text_clip);
                            let text_x = text_origin_x + slice_start as f32 * char_width;
                            let position = egui::pos2(text_x, rect.center().y);
                            let aligned =
                                Align2::LEFT_CENTER.anchor_size(position, cached.galley.size());
                            row_painter.galley(
                                aligned.min,
                                Arc::clone(&cached.galley),
                                default_text_color,
                            );
                        }
                    });
                })
            })
            .inner;

        if line_count == 0 {
            let message = if let Some(filter) = filter.as_ref() {
                if filter.is_building() {
                    format!("Filtering… {:.0}%", filter.progress() * 100.0)
                } else if filter.error().is_some() {
                    "Filter error".to_string()
                } else {
                    "No matching lines".to_string()
                }
            } else if display_base == 0 {
                "Empty file".to_string()
            } else {
                "Cleared — waiting for new lines".to_string()
            };
            ui.painter().text(
                scroll_output.inner_rect.center(),
                Align2::CENTER_CENTER,
                message,
                font_id,
                gutter_color,
            );
        }

        *last_viewport_h = scroll_output.inner_rect.height().max(ROW_HEIGHT);
        let offset_y = scroll_output.state.offset.y;
        let max_offset =
            (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
        // Scale the tolerance with the content height: at 10M rows the scroll
        // offset is ~180M px, where one f32 step is 16 px, so a fixed 4 px
        // tolerance would never count as "at bottom".
        let tolerance = BOTTOM_TOLERANCE.max(max_offset * 1.5e-7);
        let at_bottom = offset_y >= max_offset - tolerance;

        if following {
            // Pause only on a real upward scroll (wheel/trackpad input or a
            // scrollbar drag), not on layout changes such as panel toggles.
            if !at_bottom && (user_scrolled_up || offset_y < bottom_offset - tolerance) {
                *follow = false;
            }
        } else if !programmatic_scroll
            && *auto_resume
            && at_bottom
            && offset_y > *last_offset_y + 0.5
        {
            *follow = true;
        }
        *last_offset_y = offset_y;

        ViewGeometry {
            inner: scroll_output.inner_rect,
            offset: scroll_output.state.offset,
            gutter_width,
            char_width,
            line_count,
        }
    };

    // Pointer interaction (selection, double-click word, right-click focus).
    {
        let Some(tab) = state.tabs.get_mut(index) else {
            return;
        };
        let line_count = geometry.line_count;
        let cell = view_response
            .interact_pointer_pos()
            .and_then(|position| geometry.cell_at(position));
        if view_response.double_clicked() {
            view_response.request_focus();
            if let Some((row, char_index)) = cell {
                if row < line_count {
                    let line = row_file_index(tab, row)
                        .and_then(|file_row| tab.log.display_line(file_row));
                    if let Some(line) = line {
                        if let Some(range) = selection::word_at_char(&line, char_index) {
                            tab.view.selection.click_word(row, range);
                            tab.view.highlight_row = None;
                            state.ctx.request_repaint();
                        }
                    }
                }
            }
        } else if view_response.clicked() {
            view_response.request_focus();
            if let Some((row, char_index)) = cell {
                let _ = char_index;
                if row < line_count {
                    let shift = ui.input(|input| input.modifiers.shift);
                    tab.view.selection.click(row, shift);
                    tab.view.highlight_row = None;
                    state.ctx.request_repaint();
                }
            }
        } else if view_response.secondary_clicked() {
            view_response.request_focus();
            if let Some((row, _)) = cell {
                if row < line_count && !tab.view.selection.is_row_selected(row) {
                    tab.view.selection.click(row, false);
                    tab.view.highlight_row = None;
                }
            }
        }
    }

    // Keyboard navigation while the log view has focus.
    if view_response.has_focus() {
        let page_rows = ((geometry.inner.height() / ROW_HEIGHT).floor() as usize).max(1);
        let shift_down = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::ArrowDown));
        let down = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let shift_up = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::ArrowUp));
        let up = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
        let shift_page_down =
            ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::PageDown));
        let page_down = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::PageDown));
        let shift_page_up = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::PageUp));
        let page_up = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::PageUp));
        let shift_home = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::Home));
        let home = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Home));
        let shift_end = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::End));
        let end = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::End));

        let line_count = geometry.line_count;
        if line_count > 0 {
            if let Some(tab) = state.tabs.get_mut(index) {
                let current = tab.view.selection.focus_row();
                let last = line_count - 1;
                let action = if shift_down || down {
                    Some((current.map_or(0, |row| (row + 1).min(last)), shift_down))
                } else if shift_up || up {
                    Some((current.map_or(0, |row| row.saturating_sub(1)), shift_up))
                } else if shift_page_down || page_down {
                    Some((
                        current.unwrap_or(0).saturating_add(page_rows).min(last),
                        shift_page_down,
                    ))
                } else if shift_page_up || page_up {
                    Some((
                        current.unwrap_or(0).saturating_sub(page_rows),
                        shift_page_up,
                    ))
                } else if shift_home || home {
                    Some((0, shift_home))
                } else if shift_end || end {
                    Some((last, shift_end))
                } else {
                    None
                };
                if let Some((target, extend)) = action {
                    if extend {
                        tab.view.selection.extend_to(target);
                    } else {
                        tab.view.selection.click(target, false);
                    }
                    tab.view.highlight_row = None;
                    let is_last = target == last;
                    tab.view.follow = is_last;
                    tab.view.auto_resume = true;
                    tab.view.pending_scroll = Some(if is_last {
                        PendingScroll::Bottom
                    } else {
                        PendingScroll::Line {
                            index: target,
                            fraction: 1.0 / 3.0,
                        }
                    });
                    state.ctx.request_repaint();
                }
            }
        }
    }

    // Right-click context menu; entries come from the action registry.
    if view_response.context_menu_opened() || view_response.secondary_clicked() {
        let mut chosen = None;
        view_response.context_menu(|ui| {
            chosen = crate::ui::context_menu::ui(ui, state);
        });
        if let Some(id) = chosen {
            state.run_action(id);
        }
    }
}

/// Converts an RGB triple from the highlight/bookmark config to egui.
fn rgb_color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// Characters laid out for the visible horizontal slice of `line`: default or
/// whole-line colour and keyword span colours/backgrounds.
#[allow(clippy::too_many_arguments)]
fn layout_slice_galley(
    ctx: &egui::Context,
    line: &str,
    font_id: &FontId,
    style: &LineStyle,
    spans: &[highlight::Span],
    slice_start: usize,
    slice_chars: usize,
    default_color: Color32,
) -> Arc<Galley> {
    let range = char_slice_range(line, slice_start, slice_chars);
    let base_color = style.text_color.map_or(default_color, rgb_color);
    let mut job = egui::text::LayoutJob::default();
    let mut cursor = range.start;
    for span in spans {
        let start = span.range.start.max(range.start).max(cursor);
        let end = span.range.end.min(range.end);
        if start >= end || span.range.end <= range.start || span.range.start >= range.end {
            continue;
        }
        if start > cursor {
            job.append(
                &line[cursor..start],
                0.0,
                egui::TextFormat {
                    font_id: font_id.clone(),
                    color: base_color,
                    ..Default::default()
                },
            );
        }
        if end > start {
            job.append(
                &line[start..end],
                0.0,
                egui::TextFormat {
                    font_id: font_id.clone(),
                    color: span.text_color.map_or(base_color, rgb_color),
                    background: span.background.map_or(Color32::TRANSPARENT, rgb_color),
                    ..Default::default()
                },
            );
        }
        cursor = end;
    }
    if cursor < range.end {
        job.append(
            &line[cursor..range.end],
            0.0,
            egui::TextFormat {
                font_id: font_id.clone(),
                color: base_color,
                ..Default::default()
            },
        );
    }
    ctx.fonts_mut(|fonts| fonts.layout_job(job))
}

/// Character count used to size horizontal scrolling for a line. ASCII is the
/// common case and avoids a full UTF-8 decode of very long lines.
fn display_char_count(line: &str) -> usize {
    if line.is_ascii() {
        line.len()
    } else {
        line.chars().count()
    }
}

/// Byte range of the `start..start + count` character slice of `line`, clamped
/// to the line bounds.
fn char_slice_range(line: &str, start: usize, count: usize) -> std::ops::Range<usize> {
    if count == 0 {
        return 0..0;
    }
    if line.is_ascii() {
        let from = start.min(line.len());
        let to = from.saturating_add(count).min(line.len());
        return from..to;
    }
    let Some((from, _)) = line.char_indices().nth(start) else {
        return 0..0;
    };
    let to = line[from..]
        .char_indices()
        .nth(count)
        .map_or(line.len(), |(index, _)| from + index);
    from..to
}

fn hit_row_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(44, 68, 102)
    } else {
        Color32::from_rgb(206, 226, 255)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_slice_handles_ascii_and_multibyte() {
        assert_eq!(char_slice_range("abcdef", 2, 3), 2..5);
        assert_eq!(&"abcdef"[char_slice_range("abcdef", 2, 3)], "cde");
        assert_eq!(char_slice_range("abcdef", 5, 99), 5..6);
        assert_eq!(char_slice_range("abcdef", 10, 2), 6..6);
        assert_eq!(char_slice_range("abcdef", 0, 0), 0..0);

        let text = "aé€𝄞z";
        assert_eq!(display_char_count(text), 5);
        assert_eq!(&text[char_slice_range(text, 0, 2)], "aé");
        assert_eq!(&text[char_slice_range(text, 2, 2)], "€𝄞");
        assert_eq!(&text[char_slice_range(text, 4, 10)], "z");
        assert_eq!(&text[char_slice_range(text, 9, 2)], "");
    }

    #[test]
    fn cell_at_maps_pointer_to_row_and_char_with_horizontal_offset() {
        let geometry = ViewGeometry {
            inner: Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(400.0, 180.0)),
            offset: Vec2::new(0.0, 0.0),
            gutter_width: 60.0,
            char_width: 8.0,
            line_count: 100,
        };
        assert_eq!(geometry.cell_at(Pos2::new(160.0, 50.0)), Some((0, 0)));
        assert_eq!(geometry.cell_at(Pos2::new(176.0, 68.0)), Some((1, 2)));
        assert_eq!(geometry.cell_at(Pos2::new(99.0, 60.0)), None);
        // Scrolled vertically and horizontally.
        let scrolled = ViewGeometry {
            offset: Vec2::new(16.0, 36.0),
            ..geometry
        };
        assert_eq!(scrolled.cell_at(Pos2::new(160.0, 50.0)), Some((2, 2)));
    }

    #[test]
    fn both_scroll_area_content_width_grows_with_wide_rows() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        };
        let mut wide_content = false;
        let mut frame_output = ctx.run_ui(raw, |ui| {
            let output = egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, _viewport| {
                    ui.set_height(100.0);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(ui.max_rect()), |ui| {
                        ui.allocate_exact_size(Vec2::new(5000.0, ROW_HEIGHT), Sense::hover());
                    });
                });
            wide_content = output.content_size.x > output.inner_rect.width() + 1000.0;
        });
        frame_output.textures_delta.clear();
        assert!(wide_content, "wide row should extend scroll content width");
    }

    #[test]
    fn reload_reset_clears_selection_bookmarks_and_cache() {
        let mut view = ViewState::new();
        view.selection.click(1, false);
        view.bookmarks.add(1);
        view.highlight_row = Some(1);
        view.reset_for_reload(7);
        assert!(!view.selection.has_content());
        assert!(view.bookmarks.is_empty());
        assert_eq!(view.highlight_row, None);
        assert_eq!(view.seen_generation, 7);
    }

    #[test]
    fn highlight_scan_finds_next_and_previous_with_wrap() {
        let path = std::env::temp_dir().join(format!(
            "quacktail-view-highlight-scan-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::write(&path, b"one\ntwo ERROR\ntail\nwarn WARN\nend\n").unwrap();
        let log = crate::engine::LogFile::open(&path).unwrap();
        let highlighter = Highlighter::defaults();
        let scan = |forward: bool, current: Option<usize>, reader: &crate::engine::LogFile| {
            let reader = reader.clone_for_search().unwrap();
            let cancel = AtomicBool::new(false);
            let progress = AtomicUsize::new(0);
            scan_highlight_matches(
                reader,
                &highlighter,
                forward,
                current,
                5,
                &cancel,
                &progress,
            )
        };
        assert_eq!(scan(true, None, &log), Some(1));
        assert_eq!(scan(true, Some(0), &log), Some(1));
        assert_eq!(scan(true, Some(1), &log), Some(3));
        assert_eq!(scan(true, Some(3), &log), Some(1)); // wraps
        assert_eq!(scan(false, None, &log), Some(3));
        assert_eq!(scan(false, Some(1), &log), Some(3)); // wraps
        assert_eq!(scan(false, Some(3), &log), Some(1));
        assert_eq!(scan(false, Some(4), &log), Some(3));
        let _ = std::fs::remove_file(&path);
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "quacktail-view-{tag}-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ))
    }

    fn view_test_tab(log: crate::engine::LogFile, config: crate::config::ViewConfig) -> Tab {
        let generation = log.reload_generation();
        let line_count = log.line_count();
        Tab {
            id: 1,
            path: std::path::PathBuf::new(),
            log,
            watcher: None,
            watch_generation: generation,
            view: ViewState::new(),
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

    fn wait_for_filter(tab: &mut Tab) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while tab
            .filter
            .as_ref()
            .is_some_and(|filter| filter.is_building())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            std::time::Instant::now() < deadline,
            "filter did not finish building"
        );
        assert!(tab.filter.is_some(), "filter should be active");
    }

    #[test]
    fn copy_range_is_bounded_unfiltered_and_filtered() {
        let path = temp_path("copy");
        std::fs::write(&path, b"info\nERROR one\ninfo2\nERROR two\n").unwrap();
        let mut log = crate::engine::LogFile::open(&path).unwrap();

        let single = copy_display_range(&mut log, None, 0, 0);
        assert_eq!(single.text, "info");
        assert_eq!(single.lines, 1);
        assert_eq!(single.total_lines, 1);
        assert!(!single.capped);

        let middle = copy_display_range(&mut log, None, 1, 2);
        assert_eq!(
            middle.text,
            format!("ERROR one{}info2", selection::LINE_SEPARATOR)
        );
        assert_eq!(middle.lines, 2);

        let filter = crate::filter::FilterIndex::start(
            &log,
            crate::filter::FilterSpec::keyword("error", false, false),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while filter.is_building() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!filter.is_building());

        let filtered_single = copy_display_range(&mut log, Some(&filter), 0, 0);
        assert_eq!(filtered_single.text, "ERROR one");
        assert_eq!(filtered_single.lines, 1);
        let filtered_pair = copy_display_range(&mut log, Some(&filter), 0, 1);
        assert_eq!(
            filtered_pair.text,
            format!("ERROR one{}ERROR two", selection::LINE_SEPARATOR)
        );
        assert_eq!(filtered_pair.lines, 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn jump_to_file_line_translates_through_quick_filter() {
        let path = temp_path("jump-filter");
        std::fs::write(&path, b"info\nneedle line\nneedle two\n").unwrap();
        let log = crate::engine::LogFile::open(&path).unwrap();
        let config = crate::config::ViewConfig {
            quick_filter: true,
            quick_keyword: "needle".into(),
            ..crate::config::ViewConfig::default()
        };
        let mut tab = view_test_tab(log, config);
        quickbar::poll_filters(std::slice::from_mut(&mut tab));
        wait_for_filter(&mut tab);
        assert_eq!(
            quickbar::display_row_count(tab.log.line_count(), tab.filter.as_ref()),
            2
        );

        assert!(jump_to_file_line(&mut tab, 1, 3));
        assert_eq!(tab.view.selection.focus_row(), Some(0));
        assert_eq!(tab.view.highlight_row, Some(0));
        assert!(matches!(
            tab.view.pending_scroll,
            Some(PendingScroll::Line { index: 0, .. })
        ));

        tab.view.selection.clear();
        tab.view.highlight_row = None;
        tab.view.pending_scroll = None;
        assert!(!jump_to_file_line(&mut tab, 0, 3));
        assert_eq!(tab.view.selection.focus_row(), None);
        assert_eq!(tab.view.highlight_row, None);
        assert!(tab.view.pending_scroll.is_none());
        let _ = std::fs::remove_file(&path);
    }
}
