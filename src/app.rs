// SPDX-License-Identifier: GPL-3.0-only
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, FontId, Galley, Key, Modifiers, RichText, Sense, ThemePreference, Ui,
    Vec2,
};

use crate::engine::watch::LogWatcher;
use crate::engine::LogFile;
use crate::highlight::{self, HighlightRule, Highlighter};
use crate::search::{self, SearchDirection, SearchJob, SearchQuery};

const ROW_HEIGHT: f32 = 18.0;
const FONT_SIZE: f32 = 13.0;
/// Slack used when comparing the scroll position with the end of the content.
const BOTTOM_TOLERANCE: f32 = 4.0;
const SEARCH_REPAINT_INTERVAL: Duration = Duration::from_millis(50);
/// Only repaint periodically while the background index runs (progress updates).
const INDEXING_REPAINT_INTERVAL: Duration = Duration::from_millis(100);
/// Fallback poll cadence while a tab follows or indexes (network drives etc.).
const FOLLOW_FALLBACK_INTERVAL: Duration = Duration::from_secs(2);
/// Fallback poll cadence while tabs exist but none follow or index (rotation).
const IDLE_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
/// egui schedules delayed repaints slightly early (it subtracts the predicted
/// frame time), so treat the fallback deadline as due within this slack.
const FALLBACK_TIMING_SLACK: Duration = Duration::from_millis(50);
/// Cached row galleys are rebuilt after this many rendered frames as an atlas
/// safety net.
const ROW_CACHE_MAX_AGE: u64 = 120;
const THEME_STORAGE_KEY: &str = "theme";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Theme {
    Dark,
    Light,
}

impl Theme {
    fn visuals(self) -> egui::Visuals {
        match self {
            Theme::Dark => egui::Visuals::dark(),
            Theme::Light => egui::Visuals::light(),
        }
    }

    fn toggled(self) -> Self {
        match self {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }

    fn from_storage(value: &str) -> Option<Self> {
        match value {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        }
    }

    fn apply(self, ctx: &egui::Context) {
        let preference = match self {
            Theme::Dark => ThemePreference::Dark,
            Theme::Light => ThemePreference::Light,
        };
        ctx.set_theme(preference);
        ctx.set_visuals(self.visuals());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PendingScroll {
    Bottom,
    Line { index: usize, fraction: f32 },
}

#[derive(Default)]
struct SearchState {
    open: bool,
    query: String,
    match_case: bool,
    focus_requested: bool,
    last_hit: Option<usize>,
    job: Option<SearchJob>,
    status: Option<String>,
    status_is_error: bool,
}

#[derive(Default)]
struct GotoState {
    open: bool,
    input: String,
    focus_requested: bool,
    error: Option<String>,
}

#[derive(PartialEq)]
struct RowMeta {
    pixels_per_point: f32,
    font_image_size: [usize; 2],
    max_chars: usize,
    show_line_numbers: bool,
    default_text_color: Color32,
    gutter_color: Color32,
}

struct CachedRow {
    line: String,
    /// Line number (gutter colour) and truncated log text in one laid-out galley.
    galley: Arc<Galley>,
}

#[derive(Default)]
struct RowCache {
    meta: Option<RowMeta>,
    rows: HashMap<usize, CachedRow>,
    last_frame: Option<u64>,
    /// Galley laid out every frame to notice egui rebuilding its font atlas/cache.
    font_canary: Option<Arc<Galley>>,
}

impl RowCache {
    fn clear(&mut self) {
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

struct Tab {
    id: u64,
    path: PathBuf,
    log: LogFile,
    watcher: Option<LogWatcher>,
    /// `LogFile::reload_generation()` the current watcher was armed for.
    watch_generation: u64,
    follow: bool,
    /// False after the user explicitly turned Follow off; prevents scroll-to-bottom
    /// from silently turning it back on.
    auto_resume: bool,
    highlight_row: Option<usize>,
    pending_scroll: Option<PendingScroll>,
    search: SearchState,
    goto: GotoState,
    last_offset_y: f32,
    row_cache: RowCache,
}

impl Tab {
    fn new(id: u64, path: PathBuf, log: LogFile, watcher: Option<LogWatcher>) -> Self {
        let watch_generation = log.reload_generation();
        Self {
            id,
            path,
            log,
            watcher,
            watch_generation,
            follow: true,
            auto_resume: true,
            highlight_row: None,
            pending_scroll: Some(PendingScroll::Bottom),
            search: SearchState::default(),
            goto: GotoState::default(),
            last_offset_y: 0.0,
            row_cache: RowCache::default(),
        }
    }

    fn display_name(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }
}

struct OpenDialog {
    receiver: mpsc::Receiver<Option<PathBuf>>,
    thread: JoinHandle<()>,
}

pub struct QuacktailApp {
    ctx: egui::Context,
    tabs: Vec<Tab>,
    active: Option<usize>,
    next_tab_id: u64,
    theme: Theme,
    highlighter: Highlighter,
    rules: Vec<HighlightRule>,
    rule_errors: Vec<Option<String>>,
    show_highlight_editor: bool,
    open_error: Option<String>,
    timing: Option<TimingState>,
    open_dialog: Option<OpenDialog>,
    last_fallback_poll: Instant,
    frame: u64,
}

impl QuacktailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = cc
            .storage
            .and_then(|storage| storage.get_string(THEME_STORAGE_KEY))
            .and_then(|value| Theme::from_storage(&value))
            .unwrap_or(Theme::Dark);
        theme.apply(&cc.egui_ctx);

        let rules = HighlightRule::defaults();
        let rule_errors = rules
            .iter()
            .map(|rule| highlight::validate_rule(rule).err())
            .collect();
        let highlighter = Highlighter::new(&rules);

        Self {
            ctx: cc.egui_ctx.clone(),
            tabs: Vec::new(),
            active: None,
            next_tab_id: 0,
            theme,
            highlighter,
            rules,
            rule_errors,
            show_highlight_editor: false,
            open_error: None,
            timing: None,
            open_dialog: None,
            last_fallback_poll: Instant::now(),
            frame: 0,
        }
    }

    fn active_tab(&self) -> Option<&Tab> {
        let index = self.active?;
        self.tabs.get(index)
    }

    fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        let index = self.active?;
        self.tabs.get_mut(index)
    }

    fn set_theme(&mut self, ctx: &egui::Context, theme: Theme) {
        self.theme = theme;
        theme.apply(ctx);
    }

    /// Enables timing traces on stderr (process start to first frame, open times and
    /// per-frame UI work). `started` should be captured at process start.
    pub fn enable_timing(&mut self, started: Instant) {
        self.timing = Some(TimingState::new(started));
    }

    /// Opens each path as a tab, activating it. Paths already open are activated;
    /// failures show in the error banner, like File > Open.
    pub fn open_files(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            let started = self.timing.as_ref().map(|_| Instant::now());
            let before = self.tabs.len();
            self.open_path(path.clone());
            if let Some(started) = started {
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                if self.tabs.len() > before {
                    let lines = self.tabs.last().map_or(0, |tab| tab.log.line_count());
                    eprintln!(
                        "[timing] open {}: {} lines in {:.1} ms",
                        path.display(),
                        lines,
                        elapsed_ms
                    );
                } else if let Some(error) = &self.open_error {
                    eprintln!(
                        "[timing] open {} failed in {:.1} ms: {}",
                        path.display(),
                        elapsed_ms,
                        error
                    );
                }
            }
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            self.active = Some(index);
            self.open_error = None;
            return;
        }
        match LogFile::open_lazy(&path) {
            Ok(log) => {
                self.next_tab_id += 1;
                let id = self.next_tab_id;
                let watcher = create_log_watcher(&path, &self.ctx);
                self.tabs.push(Tab::new(id, path, log, watcher));
                self.active = Some(self.tabs.len() - 1);
                self.open_error = None;
                self.ctx.request_repaint();
            }
            Err(error) => {
                self.open_error = Some(format!("Could not open {}: {error}", path.display()));
            }
        }
    }

    fn pick_and_open(&mut self, ctx: &egui::Context) {
        if self.open_dialog.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("quacktail-open-dialog".to_owned())
            .spawn(move || {
                // Build and await the dialog entirely on the worker thread so the
                // UI thread never waits on native dialog creation or execution.
                let dialog = rfd::AsyncFileDialog::new().pick_file();
                let chosen = pollster::block_on(dialog);
                let path = chosen.as_ref().map(|handle| handle.path().to_path_buf());
                drop(chosen);
                let _ = sender.send(path);
                repaint_ctx.request_repaint();
            });
        match spawned {
            Ok(thread) => {
                self.open_dialog = Some(OpenDialog { receiver, thread });
            }
            Err(error) => {
                self.open_error = Some(format!("Could not open file dialog: {error}"));
            }
        }
    }

    fn poll_open_dialog(&mut self) {
        let Some(dialog) = self.open_dialog.as_mut() else {
            return;
        };
        let result = match dialog.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        if let Some(dialog) = self.open_dialog.take() {
            let _ = dialog.thread.join();
        }
        if let Some(path) = result {
            self.open_path(path);
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active = None;
        } else if let Some(active) = self.active {
            if active == index {
                self.active = Some(index.min(self.tabs.len() - 1));
            } else if active > index {
                self.active = Some(active - 1);
            }
        }
    }

    fn close_active_tab(&mut self) {
        if let Some(index) = self.active {
            self.close_tab(index);
        }
    }

    fn tab_bar_ui(&mut self, ui: &mut Ui) {
        let mut activate = None;
        let mut close = None;
        let mut open = false;

        egui::ScrollArea::horizontal()
            .id_salt("quacktail_tab_bar_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (index, tab) in self.tabs.iter().enumerate() {
                        let selected = self.active == Some(index);
                        let name = tab.display_name();
                        if ui
                            .selectable_label(selected, name)
                            .on_hover_text(tab.path.display().to_string())
                            .clicked()
                        {
                            activate = Some(index);
                        }
                        let close_response = ui.small_button("x").on_hover_text("Close tab");
                        close_response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                true,
                                format!("Close {}", tab.display_name()),
                            )
                        });
                        if close_response.clicked() {
                            close = Some(index);
                        }
                    }
                    if ui.button("Open...").clicked() {
                        open = true;
                    }
                });
            });

        if let Some(index) = activate {
            self.active = Some(index);
        }
        if let Some(index) = close {
            self.close_tab(index);
        }
        if open {
            self.pick_and_open(ui.ctx());
        }
    }

    fn toolbar_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let has_tabs = !self.tabs.is_empty();
        let has_active = self.active.is_some();
        let follow = self.active_tab().is_some_and(|tab| tab.follow);
        let rules_open = self.show_highlight_editor;
        let theme = self.theme;

        let mut close_tab = false;
        let mut toggle_follow = false;
        let mut find = false;
        let mut goto = false;
        let mut rules = false;
        let mut toggle_theme = false;

        ui.horizontal(|ui| {
            if ui
                .add_enabled(has_tabs, egui::Button::new("Close tab"))
                .clicked()
            {
                close_tab = true;
            }
            ui.separator();
            let follow_text = if follow { "Follow: on" } else { "Follow: off" };
            if ui
                .add_enabled(has_active, egui::Button::new(follow_text).selected(follow))
                .on_hover_text("Keep the view at the end of the log")
                .clicked()
            {
                toggle_follow = true;
            }
            if ui
                .add_enabled(has_active, egui::Button::new("Find..."))
                .on_hover_text("Find in log (Ctrl+F)")
                .clicked()
            {
                find = true;
            }
            if ui
                .add_enabled(has_active, egui::Button::new("Go to line..."))
                .on_hover_text("Go to line (Ctrl+G)")
                .clicked()
            {
                goto = true;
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
            let theme_text = match theme {
                Theme::Dark => "Theme: Dark",
                Theme::Light => "Theme: Light",
            };
            if ui
                .button(theme_text)
                .on_hover_text("Toggle dark/light theme (Ctrl+T)")
                .clicked()
            {
                toggle_theme = true;
            }
        });

        if close_tab {
            self.close_active_tab();
        }
        if toggle_follow {
            if let Some(tab) = self.active_tab_mut() {
                tab.follow = !tab.follow;
                tab.auto_resume = tab.follow;
                if tab.follow {
                    tab.pending_scroll = Some(PendingScroll::Bottom);
                }
            }
        }
        if find {
            if let Some(tab) = self.active_tab_mut() {
                open_find(tab);
            }
        }
        if goto {
            if let Some(tab) = self.active_tab_mut() {
                open_goto(tab);
            }
        }
        if rules {
            self.show_highlight_editor = true;
        }
        if toggle_theme {
            self.set_theme(&ctx, self.theme.toggled());
            ctx.request_repaint();
        }
    }

    fn find_bar_ui(&mut self, ui: &mut Ui) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let mut close = false;
        let mut cancel_search = false;

        ui.horizontal(|ui| {
            ui.label("Find:");
            let response = ui.add(
                egui::TextEdit::singleline(&mut tab.search.query)
                    .id_salt(("quacktail_find_query", tab.id))
                    .desired_width(260.0)
                    .hint_text("Text to find"),
            );
            if tab.search.focus_requested {
                response.request_focus();
                tab.search.focus_requested = false;
            }
            if response.changed() {
                tab.search.job = None;
                tab.search.last_hit = None;
                tab.search.status = None;
                tab.search.status_is_error = false;
            }
            if ui
                .checkbox(&mut tab.search.match_case, "Aa")
                .on_hover_text("Case sensitive")
                .changed()
            {
                tab.search.job = None;
                tab.search.last_hit = None;
                tab.search.status = None;
                tab.search.status_is_error = false;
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

            if let Some(status) = &tab.search.status {
                let color = if tab.search.status_is_error {
                    ui.visuals().error_fg_color
                } else if tab.search.last_hit.is_some() {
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
                if tab.search.job.is_some() {
                    cancel_search = true;
                } else {
                    close = true;
                }
            }
        });

        if cancel_search {
            tab.search.job = None;
            tab.search.status = Some("Search cancelled".to_owned());
            tab.search.status_is_error = false;
        }
        if close {
            tab.search.job = None;
            tab.search.open = false;
        }
    }

    fn goto_bar_ui(&mut self, ui: &mut Ui) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let line_count = tab.log.line_count();
        let mut close = false;

        ui.horizontal(|ui| {
            ui.label("Go to line:");
            let response = ui.add(
                egui::TextEdit::singleline(&mut tab.goto.input)
                    .id_salt(("quacktail_goto_input", tab.id))
                    .desired_width(90.0)
                    .hint_text("line #"),
            );
            if tab.goto.focus_requested {
                response.request_focus();
                tab.goto.focus_requested = false;
            }
            if response.changed() {
                tab.goto.error = None;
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
                tab.goto.error =
                    Some("Still indexing this file; try again in a moment.".to_owned());
                response.request_focus();
            } else if submit {
                match search::parse_line_number(&tab.goto.input, line_count) {
                    Some(line_index) => {
                        jump_to_line(tab, line_index, line_count);
                        tab.goto.open = false;
                        tab.goto.error = None;
                        tab.goto.input.clear();
                    }
                    None => {
                        tab.goto.error = Some(if line_count == 0 {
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

        if let Some(error) = &tab.goto.error {
            let color = ui.visuals().error_fg_color;
            ui.colored_label(color, error);
        }
        if close {
            tab.goto.open = false;
            tab.goto.error = None;
        }
    }

    fn status_bar_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let Some(tab) = self.active_tab() else {
                ui.label("No file open");
                return;
            };
            let status = tab.log.status();
            if status.indexing {
                ui.label(format!("Indexing… {:.0}%", status.index_progress * 100.0));
                ui.separator();
                ui.label(format!(
                    "tail preview ({} lines)",
                    format_thousands(status.line_count)
                ));
            } else {
                ui.label(format!("{} lines", format_thousands(status.line_count)));
            }
            ui.separator();
            ui.label(format_size(status.size_bytes));
            ui.separator();
            ui.label(status.encoding.label());
            if status.is_gzip {
                ui.separator();
                ui.label("gzip");
            }
            ui.separator();
            ui.label(if tab.follow {
                "Following: on"
            } else {
                "Following: off"
            });
            if let Some(error) = &status.error {
                ui.separator();
                let color = ui.visuals().error_fg_color;
                ui.colored_label(color, error);
            }
        });
    }

    fn central_ui(&mut self, ui: &mut Ui) {
        if self.tabs.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("File > Open... (Ctrl+O) to open a log file").size(16.0));
            });
            return;
        }

        let Some(index) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let highlighter = &self.highlighter;
        let frame = self.frame;

        let Tab {
            id,
            log,
            follow,
            auto_resume,
            highlight_row,
            pending_scroll,
            last_offset_y,
            row_cache,
            ..
        } = tab;

        let line_count = log.line_count();
        let show_line_numbers = !log.is_indexing();
        let hit_row = highlight_row.filter(|&row| row < line_count);
        let following = *follow;

        // Use the current frame's available height, so panel changes (find bar, goto
        // bar, error banner, window resize) do not look like the user scrolled up.
        let viewport_h = ui.available_height().max(ROW_HEIGHT);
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

        let font_id = FontId::monospace(FONT_SIZE);
        let char_width = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(&font_id, '0'));
        let char_width = if char_width > 0.5 { char_width } else { 7.5 };
        let digits = line_count.max(1).to_string().len();
        let gutter_width = (digits as f32 * char_width + 16.0).max(44.0);
        // Width of the number + one space prefix when numbers are drawn in the
        // same monospace galley as the line text.
        let number_prefix_width = if show_line_numbers {
            (digits + 1) as f32 * char_width
        } else {
            0.0
        };

        let dark_mode = ui.visuals().dark_mode;
        let default_text_color = ui.visuals().text_color();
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
                let mut area = egui::ScrollArea::vertical()
                    .id_salt(("quacktail_log_scroll", *id))
                    .auto_shrink([false, false]);
                if let Some(offset) = forced_offset {
                    area = area.vertical_scroll_offset(offset);
                }
                area.show_rows(ui, ROW_HEIGHT, line_count, |ui, row_range| {
                    let lines = log.lines(row_range.start, row_range.len());
                    let content_width = ui.available_width();
                    let text_width = (content_width - gutter_width).max(0.0);
                    let max_chars = (text_width / char_width).floor() as usize;
                    let meta = RowMeta {
                        pixels_per_point: ui.ctx().pixels_per_point(),
                        font_image_size: ui.ctx().fonts(|fonts| fonts.font_image_size()),
                        max_chars,
                        show_line_numbers,
                        default_text_color,
                        gutter_color,
                    };
                    row_cache.prepare(meta, row_range.clone(), frame, &font_canary);

                    for (offset, line) in lines.into_iter().enumerate() {
                        let row = row_range.start + offset;
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(content_width, ROW_HEIGHT),
                            Sense::hover(),
                        );
                        let cache_hit = row_cache
                            .rows
                            .get(&row)
                            .is_some_and(|cached| cached.line == line);
                        if !cache_hit {
                            let color = highlighter
                                .color_for(&line)
                                .map_or(default_text_color, |rgb| {
                                    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
                                });
                            let mut job = egui::text::LayoutJob::default();
                            if show_line_numbers {
                                let number = format!("{:>width$} ", row + 1, width = digits);
                                job.append(
                                    &number,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font_id.clone(),
                                        color: gutter_color,
                                        ..Default::default()
                                    },
                                );
                            }
                            let shown = truncate_to_chars(&line, max_chars);
                            job.append(
                                shown,
                                0.0,
                                egui::TextFormat {
                                    font_id: font_id.clone(),
                                    color,
                                    ..Default::default()
                                },
                            );
                            let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
                            row_cache.rows.insert(row, CachedRow { line, galley });
                        }
                        let cached = row_cache
                            .rows
                            .get(&row)
                            .expect("row cache entry was inserted above");
                        // Only rows laid out by show_rows (the visible window) get an
                        // AccessKit node: the full 10M-row log is never exposed.
                        response.widget_info(|| {
                            let label = if show_line_numbers {
                                format!("Line {}: {}", format_thousands(row + 1), cached.line)
                            } else {
                                cached.line.clone()
                            };
                            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label)
                        });
                        if hit_row == Some(row) {
                            ui.painter().rect_filled(rect, 0.0, hit_background);
                        }

                        let row_painter =
                            ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                        let text_x = if show_line_numbers {
                            rect.left() + gutter_width - number_prefix_width
                        } else {
                            rect.left() + gutter_width
                        };
                        let position = egui::pos2(text_x, rect.center().y);
                        let aligned =
                            Align2::LEFT_CENTER.anchor_size(position, cached.galley.size());
                        row_painter.galley(
                            aligned.min,
                            Arc::clone(&cached.galley),
                            default_text_color,
                        );
                    }
                })
            })
            .inner;

        if line_count == 0 {
            ui.painter().text(
                scroll_output.inner_rect.center(),
                Align2::CENTER_CENTER,
                "Empty file",
                font_id,
                gutter_color,
            );
        }

        let offset_y = scroll_output.state.offset.y;
        let max_offset =
            (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
        // Scale the tolerance with the content height: at 10M rows the scroll offset is
        // ~180M px, where one f32 step is 16 px, so a fixed 4 px tolerance would never
        // count as "at bottom".
        let tolerance = BOTTOM_TOLERANCE.max(max_offset * 1.5e-7);
        let at_bottom = offset_y >= max_offset - tolerance;

        if following {
            // Pause only on a real upward scroll (wheel/trackpad input or a scrollbar
            // drag), not on layout changes such as the find bar opening.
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
    }

    fn highlight_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_highlight_editor;
        let mut changed = false;
        let mut remove_index = None;
        let mut move_up = None;
        let mut move_down = None;
        let mut add_rule = false;
        let mut reset_rules = false;

        {
            let rules = &mut self.rules;
            let rule_errors = &self.rule_errors;

            egui::Window::new("Highlighting rules")
                .open(&mut open)
                .default_width(840.0)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Add rule").clicked() {
                            add_rule = true;
                        }
                        if ui.button("Reset defaults").clicked() {
                            reset_rules = true;
                        }
                        ui.label(
                            "Checked top to bottom; first matching rule wins (a rule without a \
                             colour stops later rules). New rules are added at the top.",
                        );
                    });
                    ui.separator();

                    if rules.is_empty() {
                        ui.label("No rules. Click Add rule to create one.");
                    }

                    let rule_count = rules.len();
                    for (index, rule) in rules.iter_mut().enumerate() {
                        let mut row_changed = false;
                        ui.horizontal(|ui| {
                            row_changed |= ui
                                .checkbox(&mut rule.enabled, "")
                                .on_hover_text("Enable this rule")
                                .changed();
                            row_changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut rule.pattern)
                                        .desired_width(220.0)
                                        .hint_text("Text or regex pattern"),
                                )
                                .changed();
                            if ui.selectable_label(!rule.is_regex, "Text").clicked() {
                                rule.is_regex = false;
                                row_changed = true;
                            }
                            if ui.selectable_label(rule.is_regex, "Regex").clicked() {
                                rule.is_regex = true;
                                row_changed = true;
                            }
                            row_changed |= ui
                                .checkbox(&mut rule.case_sensitive, "Aa")
                                .on_hover_text("Case sensitive")
                                .changed();
                            let mut has_color = rule.color.is_some();
                            if ui
                                .checkbox(&mut has_color, "Colour")
                                .on_hover_text("Unchecked = normal text colour")
                                .changed()
                            {
                                rule.color = if has_color {
                                    Some(highlight::WARN_RGB)
                                } else {
                                    None
                                };
                                row_changed = true;
                            }
                            if let Some(rgb) = rule.color.as_mut() {
                                row_changed |= ui.color_edit_button_srgb(rgb).changed();
                            }
                            if ui
                                .add_enabled(index > 0, egui::Button::new("Up").small())
                                .on_hover_text("Move up (higher priority)")
                                .clicked()
                            {
                                move_up = Some(index);
                            }
                            if ui
                                .add_enabled(
                                    index + 1 < rule_count,
                                    egui::Button::new("Down").small(),
                                )
                                .on_hover_text("Move down (lower priority)")
                                .clicked()
                            {
                                move_down = Some(index);
                            }
                            if ui.small_button("Remove").clicked() {
                                remove_index = Some(index);
                            }
                        });
                        if let Some(error) =
                            rule_errors.get(index).and_then(|entry| entry.as_deref())
                        {
                            let color = ui.visuals().error_fg_color;
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                ui.colored_label(color, error);
                            });
                        }
                        if row_changed {
                            changed = true;
                        }
                    }
                });
        }

        if add_rule {
            // New rules go first so they are not shadowed by the built-in INFO
            // (normal colour) rule; Up/Down moves them wherever they belong.
            self.rules.insert(
                0,
                HighlightRule {
                    pattern: String::new(),
                    is_regex: false,
                    case_sensitive: false,
                    color: Some(highlight::WARN_RGB),
                    enabled: true,
                },
            );
            changed = true;
        }
        if let Some(index) = move_up {
            if index > 0 && index < self.rules.len() {
                self.rules.swap(index, index - 1);
                changed = true;
            }
        }
        if let Some(index) = move_down {
            if index + 1 < self.rules.len() {
                self.rules.swap(index, index + 1);
                changed = true;
            }
        }
        if let Some(index) = remove_index {
            if index < self.rules.len() {
                self.rules.remove(index);
                changed = true;
            }
        }
        if reset_rules {
            self.rules = HighlightRule::defaults();
            changed = true;
        }
        self.show_highlight_editor = open;

        if changed {
            self.highlighter = Highlighter::new(&self.rules);
            self.rule_errors = self
                .rules
                .iter()
                .map(|rule| highlight::validate_rule(rule).err())
                .collect();
            for tab in &mut self.tabs {
                tab.row_cache.clear();
            }
            ctx.request_repaint();
        }
    }
}

impl eframe::App for QuacktailApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let frame_started = Instant::now();
        if let Some(timing) = self.timing.as_mut() {
            if !timing.first_frame_logged {
                timing.first_frame_logged = true;
                eprintln!(
                    "[timing] first_frame_ms={:.1}",
                    timing.started.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        let ctx = ui.ctx().clone();
        self.poll_open_dialog();
        self.frame = self.frame.wrapping_add(1);

        let now = Instant::now();
        let any_follow_or_indexing = self
            .tabs
            .iter()
            .any(|tab| tab.follow || tab.log.is_indexing());
        let fallback_interval = if any_follow_or_indexing {
            FOLLOW_FALLBACK_INTERVAL
        } else {
            IDLE_FALLBACK_INTERVAL
        };
        let fallback_due = !self.tabs.is_empty()
            && now.saturating_duration_since(self.last_fallback_poll) + FALLBACK_TIMING_SLACK
                >= fallback_interval;
        if fallback_due {
            self.last_fallback_poll = now;
        }

        let watch_ctx = self.ctx.clone();
        for tab in &mut self.tabs {
            let was_indexing = tab.log.is_indexing();
            let preview_rows = tab.log.line_count();
            let pending = tab.watcher.as_ref().is_some_and(LogWatcher::take_pending);
            // Watcher events are drained as one batch: a single poll extends by all
            // appended lines. Tabs without a working watcher (network drives) still
            // ride the fallback tick, and indexing tabs also poll on progress ticks.
            if !(pending || fallback_due || was_indexing) {
                continue;
            }
            if tab.log.poll() {
                // Re-arm the watcher after rotation/truncation reload: on macOS the
                // kqueue file watch follows the old inode until replaced.
                let generation = tab.log.reload_generation();
                if generation != tab.watch_generation {
                    tab.watch_generation = generation;
                    tab.watcher = create_log_watcher(&tab.path, &watch_ctx);
                }
                let line_count = tab.log.line_count();
                if line_count < preview_rows || (was_indexing && !tab.log.is_indexing()) {
                    tab.row_cache.clear();
                }
                if tab.highlight_row.is_some_and(|row| row >= line_count) {
                    tab.highlight_row = None;
                }
                if was_indexing && !tab.log.is_indexing() {
                    if let Some(timing) = self.timing.as_ref() {
                        eprintln!(
                            "[timing] indexing_done {}: {} lines at t={:.1}s",
                            tab.path.display(),
                            line_count,
                            timing.started.elapsed().as_secs_f64()
                        );
                    }
                }
                if was_indexing && !tab.log.is_indexing() && !tab.follow {
                    // The tail preview showed the file's last `preview_rows` lines as
                    // rows 0..preview_rows. Keep those same lines visible now that they
                    // have their real line numbers.
                    let offset_rows = (tab.last_offset_y / ROW_HEIGHT).round().max(0.0) as usize;
                    let first_visible = line_count.saturating_sub(preview_rows) + offset_rows;
                    tab.pending_scroll = Some(PendingScroll::Line {
                        index: first_visible.min(line_count.saturating_sub(1)),
                        fraction: 0.0,
                    });
                }
            }
        }
        poll_search_jobs(&mut self.tabs);
        // Repaint quickly while a background search reports progress.
        if self.tabs.iter().any(|tab| tab.search.job.is_some()) {
            ctx.request_repaint_after(SEARCH_REPAINT_INTERVAL);
        }
        // Following/idle tabs are repainted by file-change notifications; a low
        // frequency fallback still notices missed events (network drives, rotation).
        // Only indexing requests periodic frames, for progress updates.
        if !self.tabs.is_empty() {
            if self.tabs.iter().any(|tab| tab.log.is_indexing()) {
                ctx.request_repaint_after(INDEXING_REPAINT_INTERVAL);
            } else {
                let any_follow = self.tabs.iter().any(|tab| tab.follow);
                let interval = if any_follow {
                    FOLLOW_FALLBACK_INTERVAL
                } else {
                    IDLE_FALLBACK_INTERVAL
                };
                // Do not count down the remaining time here: egui subtracts the
                // predicted frame time from the delay, so a countdown would fire
                // zero-delay repaints in a burst just before the deadline.
                ctx.request_repaint_after(interval);
            }
        }

        let current_theme = self.theme;
        let mut open_requested = false;
        let mut close_requested = false;
        let mut quit_requested = false;
        let mut find_requested = false;
        let mut goto_requested = false;
        let mut rules_requested = false;
        let mut set_theme: Option<Theme> = None;

        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::COMMAND, Key::O) {
                open_requested = true;
            }
            if input.consume_key(Modifiers::COMMAND, Key::T) {
                set_theme = Some(current_theme.toggled());
            }
            if input.consume_key(Modifiers::COMMAND, Key::F) {
                find_requested = true;
            }
            if input.consume_key(Modifiers::COMMAND, Key::G) {
                goto_requested = true;
            }
        });

        let dropped_paths: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });

        let has_active = self.active.is_some();

        egui::Panel::top("quacktail_menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open...").clicked() {
                        open_requested = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(has_active, egui::Button::new("Close tab"))
                        .clicked()
                    {
                        close_requested = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        quit_requested = true;
                        ui.close();
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui
                        .selectable_label(current_theme == Theme::Dark, "Dark")
                        .clicked()
                    {
                        set_theme = Some(Theme::Dark);
                        ui.close();
                    }
                    if ui
                        .selectable_label(current_theme == Theme::Light, "Light")
                        .clicked()
                    {
                        set_theme = Some(Theme::Light);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Highlighting...").clicked() {
                        rules_requested = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Find").clicked() {
                        find_requested = true;
                        ui.close();
                    }
                    if ui.button("Go to line").clicked() {
                        goto_requested = true;
                        ui.close();
                    }
                });
            });
        });

        let mut theme_changed = false;
        if let Some(theme) = set_theme {
            self.set_theme(&ctx, theme);
            theme_changed = true;
        }
        if theme_changed {
            ui.style_mut().visuals = self.theme.visuals();
            ctx.request_repaint();
        }
        if rules_requested {
            self.show_highlight_editor = true;
        }
        if open_requested {
            self.pick_and_open(&ctx);
        }
        if close_requested {
            self.close_active_tab();
        }
        if quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if find_requested {
            if let Some(tab) = self.active_tab_mut() {
                open_find(tab);
            }
        }
        if goto_requested {
            if let Some(tab) = self.active_tab_mut() {
                open_goto(tab);
            }
        }
        for path in dropped_paths {
            self.open_path(path);
        }

        let mut dismiss_error = false;
        if self.open_error.is_some() {
            egui::Panel::top("quacktail_error_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    let color = ui.visuals().error_fg_color;
                    if let Some(error) = &self.open_error {
                        ui.colored_label(color, error);
                    }
                    if ui.button("Dismiss").clicked() {
                        dismiss_error = true;
                    }
                });
            });
        }
        if dismiss_error {
            self.open_error = None;
        }

        egui::Panel::top("quacktail_toolbar").show(ui, |ui| {
            self.toolbar_ui(ui);
        });
        egui::Panel::top("quacktail_tabs").show(ui, |ui| {
            self.tab_bar_ui(ui);
        });

        if self.active_tab().is_some_and(|tab| tab.search.open) {
            egui::Panel::top("quacktail_find_bar").show(ui, |ui| {
                self.find_bar_ui(ui);
            });
        }
        if self.active_tab().is_some_and(|tab| tab.goto.open) {
            egui::Panel::top("quacktail_goto_bar").show(ui, |ui| {
                self.goto_bar_ui(ui);
            });
        }

        egui::Panel::bottom("quacktail_status_bar").show(ui, |ui| {
            self.status_bar_ui(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.central_ui(ui);
        });

        if self.show_highlight_editor {
            self.highlight_window(&ctx);
        }

        if let Some(timing) = self.timing.as_mut() {
            timing.record(frame_started.elapsed());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(THEME_STORAGE_KEY, self.theme.as_str().to_owned());
    }
}

struct TimingState {
    started: Instant,
    first_frame_logged: bool,
    frames: u32,
    ui_total_ms: f64,
    ui_max_ms: f64,
    slow_frames: u32,
}

impl TimingState {
    fn new(started: Instant) -> Self {
        Self {
            started,
            first_frame_logged: false,
            frames: 0,
            ui_total_ms: 0.0,
            ui_max_ms: 0.0,
            slow_frames: 0,
        }
    }

    /// Accumulates the time spent inside `App::ui` (layout, line fetch, highlighting)
    /// and prints a cumulative trace every 50 frames. GPU paint happens after `ui`
    /// returns and is not included.
    fn record(&mut self, elapsed: Duration) {
        let ms = elapsed.as_secs_f64() * 1000.0;
        self.frames += 1;
        self.ui_total_ms += ms;
        self.ui_max_ms = self.ui_max_ms.max(ms);
        if ms > 16.7 {
            self.slow_frames += 1;
        }
        if self.frames.is_multiple_of(50) {
            eprintln!(
                "[timing] t={:.1}s frames={} avg_ui_ms={:.2} max_ui_ms={:.2} slow_over_16ms={}",
                self.started.elapsed().as_secs_f64(),
                self.frames,
                self.ui_total_ms / f64::from(self.frames),
                self.ui_max_ms,
                self.slow_frames
            );
        }
    }
}

/// Creates a file watcher for `path` that wakes the egui event loop when the log
/// changes (immediately when possible, or at the next 200 ms batch slot).
fn create_log_watcher(path: &std::path::Path, ctx: &egui::Context) -> Option<LogWatcher> {
    let ctx = ctx.clone();
    LogWatcher::new(path, move |delay| {
        if delay.is_zero() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(delay);
        }
    })
    .ok()
}

fn open_find(tab: &mut Tab) {
    tab.search.open = true;
    tab.search.focus_requested = true;
}

fn open_goto(tab: &mut Tab) {
    tab.goto.open = true;
    tab.goto.focus_requested = true;
    tab.goto.error = None;
}

fn jump_to_line(tab: &mut Tab, line_index: usize, line_count: usize) {
    tab.highlight_row = Some(line_index);
    let is_last = line_index + 1 >= line_count;
    tab.follow = is_last;
    tab.auto_resume = true;
    tab.pending_scroll = Some(if is_last {
        PendingScroll::Bottom
    } else {
        PendingScroll::Line {
            index: line_index,
            fraction: 1.0 / 3.0,
        }
    });
}

fn perform_search(tab: &mut Tab, direction: SearchDirection) {
    // Cancel any in-flight search before validating the new one.
    tab.search.job = None;
    if tab.log.is_indexing() {
        tab.search.status = Some("Indexing in progress…".to_owned());
        tab.search.status_is_error = false;
        return;
    }
    let query = SearchQuery {
        text: tab.search.query.clone(),
        match_case: tab.search.match_case,
    };
    if query.is_empty() {
        tab.search.status = Some("Enter text to find".to_owned());
        tab.search.status_is_error = false;
        return;
    }
    let line_count = tab.log.line_count();
    if line_count == 0 {
        tab.search.status = Some("No matches".to_owned());
        tab.search.status_is_error = true;
        tab.search.last_hit = None;
        return;
    }

    let current = tab.search.last_hit.filter(|&hit| hit < line_count);
    match SearchJob::start(&tab.log, query, current, line_count, direction) {
        Ok(job) => {
            tab.search.job = Some(job);
            tab.search.status = Some("Searching… 0%".to_owned());
            tab.search.status_is_error = false;
        }
        Err(err) => {
            let still_indexing = err == "still indexing";
            tab.search.status = Some(if still_indexing {
                "Indexing in progress…".to_owned()
            } else {
                err
            });
            tab.search.status_is_error = !still_indexing;
        }
    }
}

fn poll_search_jobs(tabs: &mut [Tab]) {
    for tab in tabs {
        let Some(job) = tab.search.job.as_mut() else {
            continue;
        };
        let progress = job.progress();
        let outcome = job.try_finish();
        if let Some(outcome) = outcome {
            tab.search.job = None;
            let line_count = tab.log.line_count();
            match outcome.hit.filter(|&hit| hit < line_count) {
                Some(hit) => {
                    tab.search.last_hit = Some(hit);
                    tab.search.status_is_error = false;
                    let label = format!("Line {}", format_thousands(hit + 1));
                    tab.search.status = Some(if outcome.wrapped {
                        format!("{label} (wrapped)")
                    } else {
                        label
                    });
                    jump_to_line(tab, hit, line_count);
                }
                None => {
                    tab.search.last_hit = None;
                    tab.search.status = Some("No matches".to_owned());
                    tab.search.status_is_error = true;
                }
            }
        } else {
            let percent = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            tab.search.status = Some(format!("Searching… {percent}%"));
        }
    }
}

fn truncate_to_chars(line: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    if line.len() <= max_chars {
        return line;
    }
    match line.char_indices().nth(max_chars) {
        Some((byte_index, _)) => &line[..byte_index],
        None => line,
    }
}

fn hit_row_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(44, 68, 102)
    } else {
        Color32::from_rgb(206, 226, 255)
    }
}

fn format_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let first_group = digits.len() % 3;
    for (index, ch) in digits.chars().enumerate() {
        if index > 0
            && (index == first_group
                || (index > first_group && (index - first_group).is_multiple_of(3)))
        {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let size = bytes as f64;
    if size < KB {
        format!("{bytes} B")
    } else if size < MB {
        format!("{:.1} KB", size / KB)
    } else if size < GB {
        format!("{:.1} MB", size / MB)
    } else {
        format!("{:.2} GB", size / GB)
    }
}
