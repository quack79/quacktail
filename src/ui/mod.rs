// SPDX-License-Identifier: GPL-3.0-only
//! Shared UI state and frame orchestration.
//!
//! Feature lanes own one file each under `src/ui/`:
//! - `tabs.rs`: `Tab`, open/close tabs, tab bar, watcher creation, open dialog
//! - `view.rs`: log view rendering, scroll/follow, row cache, highlight editor,
//!   theme actions
//! - `toolbar.rs`: toolbar buttons dispatching registered actions
//! - `find.rs`: find/go-to bars, background search polling
//! - `status.rs`: status bar
//! - `menu.rs`: menu bar built from the action registry, Quit action
//!
//! Cross-lane state is limited to the fields on [`UiState`]; each module's
//! private state lives with its widgets (`Tab`, `ViewState`, `FindState`).

pub mod about;
pub mod find;
pub mod highlight_dialog;
pub mod menu;
pub mod quickbar;
pub mod status;
pub mod tabs;
pub mod toolbar;
pub mod view;
pub mod wildcard_dialog;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Ui};

use crate::actions::{ActionId, ActionRegistry};
use crate::engine::watch::LogWatcher;

/// Only repaint periodically while the background index runs (progress updates).
const INDEXING_REPAINT_INTERVAL: Duration = Duration::from_millis(100);
/// Fallback poll cadence while a tab follows or indexes (network drives etc.).
const FOLLOW_FALLBACK_INTERVAL: Duration = Duration::from_secs(2);
/// Fallback poll cadence while tabs exist but none follow or index (rotation).
const IDLE_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
/// egui schedules delayed repaints slightly early (it subtracts the predicted
/// frame time), so treat the fallback deadline as due within this slack.
const FALLBACK_TIMING_SLACK: Duration = Duration::from_millis(50);
const THEME_STORAGE_KEY: &str = "theme";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

impl Theme {
    pub(crate) fn visuals(self) -> egui::Visuals {
        match self {
            Theme::Dark => egui::Visuals::dark(),
            Theme::Light => egui::Visuals::light(),
        }
    }

    pub(crate) fn toggled(self) -> Self {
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

    pub(crate) fn apply(self, ctx: &egui::Context) {
        let preference = match self {
            Theme::Dark => egui::ThemePreference::Dark,
            Theme::Light => egui::ThemePreference::Light,
        };
        ctx.set_theme(preference);
        ctx.set_visuals(self.visuals());
    }
}

pub(crate) struct TimingState {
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

    /// Accumulates the time spent inside one UI frame (layout, line fetch,
    /// highlighting) and prints a cumulative trace every 50 frames. GPU paint
    /// happens after the frame returns and is not included.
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

/// Shared application state passed to every UI lane.
pub struct UiState {
    /// egui context (repaints, theme, viewport commands).
    pub(crate) ctx: egui::Context,
    /// Open tabs; each tab owns its view and find state.
    pub(crate) tabs: Vec<tabs::Tab>,
    /// Index into `tabs` of the active tab.
    pub(crate) active: Option<usize>,
    pub(crate) next_tab_id: u64,
    pub(crate) theme: Theme,
    pub(crate) show_highlight_editor: bool,
    pub(crate) highlight_dialog: highlight_dialog::DialogState,
    pub(crate) open_error: Option<String>,
    pub(crate) timing: Option<TimingState>,
    pub(crate) open_dialog: Option<tabs::OpenDialog>,
    last_fallback_poll: Instant,
    pub(crate) frame: u64,
    pub(crate) actions: ActionRegistry,
}

impl UiState {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = cc
            .storage
            .and_then(|storage| storage.get_string(THEME_STORAGE_KEY))
            .and_then(|value| Theme::from_storage(&value))
            .unwrap_or(Theme::Dark);
        theme.apply(&cc.egui_ctx);

        let mut actions = ActionRegistry::new();
        menu::register(&mut actions);
        about::register(&mut actions);
        wildcard_dialog::register(&mut actions);
        tabs::register(&mut actions);
        view::register(&mut actions);
        find::register(&mut actions);
        toolbar::register(&mut actions);
        status::register(&mut actions);
        crate::platform::update::register(&mut actions);
        actions.sort_menus();

        Self {
            ctx: cc.egui_ctx.clone(),
            tabs: Vec::new(),
            active: None,
            next_tab_id: 0,
            theme,
            show_highlight_editor: false,
            highlight_dialog: highlight_dialog::DialogState::default(),
            open_error: None,
            timing: None,
            open_dialog: None,
            last_fallback_poll: Instant::now(),
            frame: 0,
            actions,
        }
    }

    pub(crate) fn active_tab(&self) -> Option<&tabs::Tab> {
        let index = self.active?;
        self.tabs.get(index)
    }

    pub(crate) fn active_tab_mut(&mut self) -> Option<&mut tabs::Tab> {
        let index = self.active?;
        self.tabs.get_mut(index)
    }

    pub(crate) fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        theme.apply(&self.ctx);
    }

    /// Enables timing traces on stderr (process start to first frame, open times
    /// and per-frame UI work). `started` should be captured at process start.
    pub(crate) fn enable_timing(&mut self, started: Instant) {
        self.timing = Some(TimingState::new(started));
    }

    pub(crate) fn action_enabled(&self, id: ActionId) -> bool {
        self.actions
            .get(id)
            .is_some_and(|action| (action.enabled)(self))
    }

    /// Runs a registered action if it exists and is currently enabled.
    pub(crate) fn run_action(&mut self, id: ActionId) {
        let action = self.actions.get(id).copied();
        if let Some(action) = action {
            if (action.enabled)(self) {
                (action.run)(self);
            }
        }
    }

    fn poll_logs_and_schedule_repaints(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let any_follow_or_indexing = self
            .tabs
            .iter()
            .any(|tab| tab.view.follow || tab.log.is_indexing());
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
                quickbar::trigger_filter(tab);
                // Re-arm the watcher after rotation/truncation reload: on macOS the
                // kqueue file watch follows the old inode until replaced.
                let generation = tab.log.reload_generation();
                if generation != tab.watch_generation {
                    tab.watch_generation = generation;
                    tab.watcher = tabs::create_log_watcher(&tab.path, &watch_ctx);
                }
                let line_count = tab.log.line_count();
                if line_count < preview_rows || (was_indexing && !tab.log.is_indexing()) {
                    tab.view.row_cache.clear();
                }
                if tab.view.highlight_row.is_some_and(|row| row >= line_count) {
                    tab.view.highlight_row = None;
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
                if was_indexing && !tab.log.is_indexing() && !tab.view.follow {
                    // The tail preview showed the file's last `preview_rows` lines as
                    // rows 0..preview_rows. Keep those same lines visible now that they
                    // have their real line numbers.
                    let offset_rows =
                        (tab.view.last_offset_y / view::ROW_HEIGHT).round().max(0.0) as usize;
                    let first_visible = line_count.saturating_sub(preview_rows) + offset_rows;
                    tab.view.pending_scroll = Some(view::PendingScroll::Line {
                        index: first_visible.min(line_count.saturating_sub(1)),
                        fraction: 0.0,
                    });
                }
            }
        }
        find::poll_search_jobs(&mut self.tabs);
        quickbar::poll_filters(&mut self.tabs);
        if let Some(delay) = quickbar::repaint_delay(&self.tabs) {
            ctx.request_repaint_after(delay);
        }
        // Repaint quickly while a background search reports progress.
        if self.tabs.iter().any(|tab| tab.find.search.job.is_some()) {
            ctx.request_repaint_after(find::SEARCH_REPAINT_INTERVAL);
        }
        // Following/idle tabs are repainted by file-change notifications; a low
        // frequency fallback still notices missed events (network drives, rotation).
        // Only indexing requests periodic frames, for progress updates.
        if !self.tabs.is_empty() {
            if self.tabs.iter().any(|tab| tab.log.is_indexing()) {
                ctx.request_repaint_after(INDEXING_REPAINT_INTERVAL);
            } else {
                let any_follow = self.tabs.iter().any(|tab| tab.view.follow);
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
    }

    fn error_banner_ui(&mut self, ui: &mut Ui) {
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
    }

    /// Draws one frame of the whole window: poll background work, handle
    /// shortcuts/menu/drops, then lay out the panels in `src/ui/` order.
    pub(crate) fn frame(&mut self, ui: &mut Ui) {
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
        self.poll_logs_and_schedule_repaints(&ctx);

        let dropped_paths: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });

        // Collect shortcut triggers, render the menu bar with pre-action state,
        // then run the chosen actions (matching the previous flag-based order).
        let shortcut_actions = self.actions.consume_shortcuts(&ctx, self);
        let menu_action = menu::menu_bar_ui(ui, self);
        let theme_before_actions = self.theme;
        for id in shortcut_actions {
            self.run_action(id);
        }
        if let Some(id) = menu_action {
            self.run_action(id);
        }
        if self.theme != theme_before_actions {
            ui.style_mut().visuals = self.theme.visuals();
            ctx.request_repaint();
        }
        for path in dropped_paths {
            self.open_path(path);
        }

        self.error_banner_ui(ui);

        egui::Panel::top("quacktail_toolbar").show(ui, |ui| {
            toolbar::toolbar_ui(ui, self);
        });
        egui::Panel::top("quacktail_tabs").show(ui, |ui| {
            tabs::tab_bar_ui(ui, self);
        });
        if self.active_tab().is_some() {
            egui::Panel::top("quacktail_quickbar").show(ui, |ui| {
                quickbar::toolbar_ui(ui, self);
            });
        }

        if self.active_tab().is_some_and(|tab| tab.find.search.open) {
            egui::Panel::top("quacktail_find_bar").show(ui, |ui| {
                find::find_bar_ui(ui, self);
            });
        }
        if self.active_tab().is_some_and(|tab| tab.find.goto.open) {
            egui::Panel::top("quacktail_goto_bar").show(ui, |ui| {
                find::goto_bar_ui(ui, self);
            });
        }

        egui::Panel::bottom("quacktail_status_bar").show(ui, |ui| {
            status::status_bar_ui(ui, self);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            view::central_ui(ui, self);
        });

        if self.show_highlight_editor {
            highlight_dialog::window(self, &ctx);
        }
        about::window(&ctx);
        wildcard_dialog::window(&ctx, self);
        crate::platform::update::window(&ctx);

        if let Some(timing) = self.timing.as_mut() {
            timing.record(frame_started.elapsed());
        }
    }

    pub(crate) fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(THEME_STORAGE_KEY, self.theme.as_str().to_owned());
    }
}

/// Formats an integer with `,` thousands separators for labels and diagnostics.
pub(crate) fn format_thousands(value: usize) -> String {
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
