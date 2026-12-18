// SPDX-License-Identifier: GPL-3.0-only
//! Tabs: `Tab` state, open/close lifecycle, tab bar, watcher creation and the
//! non-blocking native Open dialog.

use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::thread::JoinHandle;
use std::time::Instant;

use eframe::egui::{self, Key, Modifiers, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::config::{LayoutMode, ViewConfig};
use crate::engine::watch::LogWatcher;
use crate::engine::{EncodingKind, LogFile};
use crate::filter::FilterIndex;
use crate::highlight::{ActivityTracker, Highlighter};
use crate::ui::find::FindState;
use crate::ui::view::ViewState;
use crate::ui::UiState;

pub(crate) const OPEN_FILE: ActionId = ActionId("file.open");
pub(crate) const CLOSE_TAB: ActionId = ActionId("tabs.close");

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: OPEN_FILE,
        label: "Open...",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::O)),
        enabled: |_| true,
        run: |state| state.pick_and_open(),
        menu: Some(MenuPlacement::new(Menu::File, 10)),
    });
    registry.register(Action {
        id: CLOSE_TAB,
        label: "Close tab",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::F4)),
        enabled: |state| state.active.is_some(),
        run: |state| state.close_active_tab(),
        menu: Some(MenuPlacement::new(Menu::File, 11)),
    });
}

pub struct Tab {
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
    pub(crate) log: LogFile,
    pub(crate) watcher: Option<LogWatcher>,
    /// `LogFile::reload_generation()` the current watcher was armed for.
    pub(crate) watch_generation: u64,
    /// Log view state (follow, scroll, row cache, highlight row).
    pub(crate) view: ViewState,
    /// Find and go-to bar state.
    pub(crate) find: FindState,
    /// Per-view options (keyword rules, colours, font, intervals) saved in
    /// sessions; filled from the saved defaults for new views.
    pub(crate) config: ViewConfig,
    /// Compiled highlighting rules for this view (rebuilt on rule edits).
    pub(crate) highlighter: Highlighter,
    /// Inactive tab received appended lines since it was last active.
    pub(crate) unread: bool,
    /// Alert marker set through [`UiState::set_tab_warning`].
    pub(crate) warning: bool,
    /// Background filtered line index for the quick keyword bar.
    pub(crate) filter: Option<FilterIndex>,
    /// Last quick-filter start error (for example while the file indexes).
    pub(crate) filter_error: Option<String>,
    /// Appended-line tracker for hit counters and alert markers.
    pub(crate) activity: ActivityTracker,
}

impl Tab {
    fn new(
        id: u64,
        path: PathBuf,
        log: LogFile,
        watcher: Option<LogWatcher>,
        config: ViewConfig,
    ) -> Self {
        let watch_generation = log.reload_generation();
        let activity = ActivityTracker::new(watch_generation, log.line_count());
        let highlighter = Highlighter::new(&config.keywords);
        Self {
            id,
            path,
            log,
            watcher,
            watch_generation,
            view: ViewState::new(),
            find: FindState::default(),
            config,
            highlighter,
            unread: false,
            warning: false,
            filter: None,
            filter_error: None,
            activity,
        }
    }

    pub(crate) fn display_name(&self) -> String {
        if let Some(pattern) = self.log.wildcard_pattern() {
            let pattern_name = file_name_or_display(pattern);
            if self.log.is_waiting_for_files() {
                return format!("{pattern_name} (waiting)");
            }
            if let Some(current) = self.log.current_file() {
                return format!("{pattern_name} → {}", file_name_or_display(current));
            }
            return format!("{pattern_name} (waiting)");
        }
        let file_name = match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        };
        if self.config.title_match_filename {
            return file_name;
        }
        self.config
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map_or(file_name, str::to_owned)
    }

    /// Tab label: display name plus ` Hits=N` when a rule counts hits.
    pub(crate) fn display_tab_title(&self) -> String {
        let name = self.display_name();
        if self.highlighter.has_hit_counter() {
            format!("{name} Hits={}", self.activity.hits())
        } else {
            name
        }
    }
}

fn file_name_or_display(path: &std::path::Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

fn config_encoding(config: &ViewConfig) -> Option<EncodingKind> {
    config
        .encoding
        .as_deref()
        .and_then(EncodingKind::from_label)
}

fn open_config_log(config: &ViewConfig) -> Result<LogFile, String> {
    LogFile::open_lazy_with_encoding(&config.path, config_encoding(config))
}

/// Replaces a tab's view options and re-applies its saved encoding when the
/// running log uses a different override.
fn apply_view_config(tab: &mut Tab, config: ViewConfig) {
    let encoding = config_encoding(&config);
    tab.config = config;
    if tab.log.forced_encoding() != encoding {
        tab.log.set_encoding(encoding);
        tab.config.encoding = encoding.map(|kind| kind.label().to_owned());
        tab.view.highlight_row = None;
    }
    tab.highlighter = Highlighter::new(&tab.config.keywords);
    tab.view.row_cache.clear();
}

/// Worker thread awaiting the native file dialog so the UI never blocks on it.
pub(crate) struct OpenDialog {
    pub(crate) receiver: mpsc::Receiver<Option<PathBuf>>,
    pub(crate) thread: JoinHandle<()>,
}

/// Creates a file watcher for `path` that wakes the egui event loop when the log
/// changes (immediately when possible, or at the next 200 ms batch slot).
pub(crate) fn create_log_watcher(
    path: &std::path::Path,
    ctx: &egui::Context,
) -> Option<LogWatcher> {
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

impl UiState {
    /// Opens each path as a tab, activating it. Paths already open are activated;
    /// failures show in the error banner, like File > Open.
    pub(crate) fn open_files(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut any = false;
        for path in paths {
            any = true;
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
        if !any && self.tabs.is_empty() {
            self.startup_restore_done = true;
            crate::session::restore_last_session(self);
        }
    }

    pub(crate) fn open_tab_with_config(&mut self, config: ViewConfig) -> Result<usize, String> {
        let path = config.path.clone();
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            apply_view_config(&mut self.tabs[index], config);
            self.activate_tab(index);
            self.open_error = None;
            return Ok(index);
        }
        match open_config_log(&config) {
            Ok(log) => {
                self.next_tab_id += 1;
                let id = self.next_tab_id;
                let watcher = create_log_watcher(&path, &self.ctx);
                self.tabs.push(Tab::new(id, path, log, watcher, config));
                let index = self.tabs.len() - 1;
                self.activate_tab(index);
                self.open_error = None;
                self.ctx.request_repaint();
                Ok(index)
            }
            Err(error) => Err(format!("Could not open {}: {error}", path.display())),
        }
    }

    pub(crate) fn close_all_tabs(&mut self) {
        self.tabs.clear();
        self.active = None;
        self.layout = LayoutMode::None;
    }

    pub(crate) fn open_path(&mut self, path: PathBuf) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            self.activate_tab(index);
            self.open_error = None;
            crate::recent::record_recent(self, &path);
            return;
        }
        match LogFile::open_lazy(&path) {
            Ok(log) => {
                self.next_tab_id += 1;
                let id = self.next_tab_id;
                let watcher = create_log_watcher(&path, &self.ctx);
                let config = ViewConfig::with_defaults(&path, &self.settings.defaults);
                crate::recent::record_recent(self, &path);
                self.tabs.push(Tab::new(id, path, log, watcher, config));
                let index = self.tabs.len() - 1;
                self.activate_tab(index);
                self.open_error = None;
                self.ctx.request_repaint();
            }
            Err(error) => {
                let message = format!("Could not open {}: {error}", path.display());
                crate::platform::logging::error(&message);
                self.open_error = Some(message);
            }
        }
    }

    pub(crate) fn pick_and_open(&mut self) {
        if self.open_dialog.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let repaint_ctx = self.ctx.clone();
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

    pub(crate) fn poll_open_dialog(&mut self) {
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

    pub(crate) fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active = None;
        } else if let Some(active) = self.active {
            let new_active = if active == index {
                index.min(self.tabs.len() - 1)
            } else if active > index {
                active - 1
            } else {
                active
            };
            self.active = Some(new_active);
            if let Some(tab) = self.tabs.get_mut(new_active) {
                tab.unread = false;
                tab.warning = false;
            }
        }
    }

    pub(crate) fn close_active_tab(&mut self) {
        if let Some(index) = self.active {
            self.close_tab(index);
        }
    }

    /// Closes every tab except `index`, which becomes the active tab.
    pub(crate) fn close_other_tabs(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let keep = self.tabs.remove(index);
        self.tabs.clear();
        self.tabs.push(keep);
        self.active = Some(0);
        if let Some(tab) = self.tabs.first_mut() {
            tab.unread = false;
            tab.warning = false;
        }
    }

    /// Activates the tab at `index` and clears its unread/alert markers.
    pub(crate) fn activate_tab(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.unread = false;
            tab.warning = false;
            self.active = Some(index);
        }
    }

    /// Stable id of the active tab, for alert markers.
    pub fn active_tab_id(&self) -> Option<u64> {
        self.active_tab().map(|tab| tab.id)
    }

    /// Sets or clears the alert/warning marker shown on a tab (used by keyword
    /// alert highlighting).
    pub fn set_tab_warning(&mut self, tab_id: u64, warning: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.warning = warning;
        }
    }

    /// Sets or clears the alert/warning marker on the active tab.
    pub fn set_active_tab_warning(&mut self, warning: bool) {
        if let Some(tab) = self.active_tab_mut() {
            tab.warning = warning;
        }
    }
}

/// Reorders `items` by moving `from` to `to`, returning whether it moved.
pub(crate) fn reorder_vec<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from == to || from >= items.len() || to >= items.len() {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

/// New index of `index` after moving `from` to `to`.
pub(crate) fn moved_index(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < to && index > from && index <= to {
        index - 1
    } else if from > to && index >= to && index < from {
        index + 1
    } else {
        index
    }
}

pub(crate) fn reorder_tabs(
    tabs: &mut Vec<Tab>,
    active: &mut Option<usize>,
    from: usize,
    to: usize,
) {
    if reorder_vec(tabs, from, to) {
        if let Some(index) = active.as_mut() {
            *index = moved_index(*index, from, to);
        }
    }
}

fn drop_target(rects: &[egui::Rect], x: f32) -> Option<usize> {
    if rects.is_empty() {
        return None;
    }
    for (index, rect) in rects.iter().enumerate() {
        if x >= rect.left() && x <= rect.right() {
            return Some(index);
        }
    }
    rects
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (x - a.center().x)
                .abs()
                .total_cmp(&(x - b.center().x).abs())
        })
        .map(|(index, _)| index)
}

fn open_containing_folder(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let folder = path.parent().unwrap_or(path);
        let _ = std::process::Command::new("xdg-open").arg(folder).spawn();
    }
}

pub(crate) fn tab_bar_ui(ui: &mut Ui, state: &mut UiState) {
    let mut activate = None;
    let mut close = None;
    let mut open = false;
    let mut context_open_folder = None;
    let mut context_copy_path = None;
    let mut context_close = None;
    let mut context_close_others = None;
    let mut drag_started = None;
    let mut drag_stopped_pos = None;
    let mut tab_rects: Vec<egui::Rect> = Vec::with_capacity(state.tabs.len());
    let active = state.active;

    egui::ScrollArea::horizontal()
        .id_salt("quacktail_tab_bar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, tab) in state.tabs.iter().enumerate() {
                    let selected = active == Some(index);
                    let name = tab.display_tab_title();
                    let path = tab.path.clone();
                    let label = ui
                        .selectable_label(selected, name)
                        .on_hover_text(path.display().to_string());
                    label.context_menu(|ui| {
                        if ui.button("Open Folder").clicked() {
                            context_open_folder = Some(index);
                            ui.close();
                        }
                        if ui.button("Copy Path").clicked() {
                            context_copy_path = Some(index);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Close").clicked() {
                            context_close = Some(index);
                            ui.close();
                        }
                        if ui.button("Close Others").clicked() {
                            context_close_others = Some(index);
                            ui.close();
                        }
                    });
                    if label.clicked() {
                        activate = Some(index);
                    }
                    if label.middle_clicked() {
                        close = Some(index);
                    }
                    let drag_id = egui::Id::new(("quacktail_tab_drag", tab.id));
                    let drag_response = ui.interact(label.rect, drag_id, egui::Sense::drag());
                    if drag_response.drag_started() {
                        drag_started = Some(index);
                    }
                    if drag_response.drag_stopped() {
                        drag_stopped_pos = ui
                            .ctx()
                            .pointer_interact_pos()
                            .or_else(|| drag_response.interact_pointer_pos());
                    }
                    if tab.unread || tab.warning {
                        let (dot_rect, dot_response) =
                            ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        let color = if tab.warning {
                            egui::Color32::from_rgb(255, 193, 7)
                        } else {
                            egui::Color32::from_rgb(220, 53, 69)
                        };
                        ui.painter().circle_filled(dot_rect.center(), 4.0, color);
                        let _ = dot_response.on_hover_text(if tab.warning {
                            "Alert"
                        } else {
                            "Changed since last viewed"
                        });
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
                    tab_rects.push(label.rect.union(close_response.rect));
                }
                if ui.button("Open...").clicked() {
                    open = true;
                }
            });
        });

    if let Some(from) = drag_started {
        state.tab_drag = Some(from);
    }
    if let Some(pos) = drag_stopped_pos {
        if let Some(from) = state.tab_drag.take() {
            if let Some(to) = drop_target(&tab_rects, pos.x) {
                reorder_tabs(&mut state.tabs, &mut state.active, from, to);
                activate = None;
            }
        }
    }
    if let Some(index) = context_open_folder {
        if let Some(tab) = state.tabs.get(index) {
            open_containing_folder(&tab.path);
        }
    }
    if let Some(index) = context_copy_path {
        if let Some(tab) = state.tabs.get(index) {
            state.ctx.copy_text(tab.path.display().to_string());
        }
    }
    if let Some(index) = context_close_others {
        state.close_other_tabs(index);
    }
    if let Some(index) = context_close {
        state.close_tab(index);
    }
    if let Some(index) = activate {
        state.activate_tab(index);
    }
    if let Some(index) = close {
        state.close_tab(index);
    }
    if open {
        state.run_action(OPEN_FILE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn moved_index_adjusts_for_moves() {
        assert_eq!(moved_index(0, 0, 2), 2);
        assert_eq!(moved_index(1, 0, 2), 0);
        assert_eq!(moved_index(2, 0, 2), 1);
        assert_eq!(moved_index(2, 2, 0), 0);
        assert_eq!(moved_index(0, 2, 0), 1);
        assert_eq!(moved_index(1, 2, 0), 2);
        assert_eq!(moved_index(1, 0, 2), 0);
        assert_eq!(moved_index(3, 0, 2), 3);
    }

    #[test]
    fn reorder_vec_moves_and_rejects_invalid() {
        let mut items = vec!["a", "b", "c", "d"];
        assert!(reorder_vec(&mut items, 0, 2));
        assert_eq!(items, vec!["b", "c", "a", "d"]);
        assert!(reorder_vec(&mut items, 3, 1));
        assert_eq!(items, vec!["b", "d", "c", "a"]);
        assert!(!reorder_vec(&mut items, 1, 1));
        assert!(!reorder_vec(&mut items, 0, 9));
        assert_eq!(items, vec!["b", "d", "c", "a"]);
    }

    #[test]
    fn wildcard_tab_title_shows_pattern_current_file_and_waiting() {
        let dir = std::env::temp_dir().join(format!(
            "quacktail-tabs-wildcard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let pattern = dir.join("service-*.log");
        let log = LogFile::open_lazy_with_encoding(&pattern, None).unwrap();
        let mut tab = Tab::new(1, pattern.clone(), log, None, ViewConfig::new(&pattern));
        assert_eq!(tab.display_name(), "service-*.log (waiting)");

        let current = dir.join("service-1.log");
        fs::write(&current, "one\n").unwrap();
        tab.log.poll();
        assert_eq!(tab.display_name(), "service-*.log → service-1.log");
        while tab.log.status().indexing {
            tab.log.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        fs::remove_file(&current).unwrap();
        tab.log.poll();
        assert_eq!(tab.display_name(), "service-*.log (waiting)");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_restore_opens_with_saved_override() {
        let dir = std::env::temp_dir().join(format!(
            "quacktail-tabs-encoding-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("utf16.log");
        let mut bytes = Vec::new();
        for unit in "first\nsecond\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut config = ViewConfig::new(&path);
        config.encoding = Some("UTF-16 LE".to_owned());
        let log = open_config_log(&config).unwrap();
        assert_eq!(log.forced_encoding(), Some(EncodingKind::Utf16Le));
        assert_eq!(log.status().encoding, EncodingKind::Utf16Le);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_restore_updates_reused_tab() {
        let dir = std::env::temp_dir().join(format!(
            "quacktail-tabs-reuse-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.txt");
        fs::write(&path, "hello\n").unwrap();
        let log = LogFile::open_lazy(&path).unwrap();
        let mut tab = Tab::new(1, path.clone(), log, None, ViewConfig::new(&path));
        assert_eq!(tab.log.forced_encoding(), None);

        let mut config = ViewConfig::new(&path);
        config.encoding = Some("UTF-16 LE".to_owned());
        apply_view_config(&mut tab, config);
        assert_eq!(tab.log.forced_encoding(), Some(EncodingKind::Utf16Le));
        assert_eq!(tab.config.encoding.as_deref(), Some("UTF-16 LE"));

        apply_view_config(&mut tab, ViewConfig::new(&path));
        assert_eq!(tab.log.forced_encoding(), None);
        assert_eq!(tab.config.encoding, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_tab_uses_saved_defaults_immediately_and_after_restart() {
        use crate::config::{AppSettings, HexColor, KeywordRule};
        use crate::settings::SettingsStore;
        use crate::ui::test_state;

        let dir = std::env::temp_dir().join(format!(
            "quacktail-tabs-defaults-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let log_a = dir.join("a.log");
        let log_b = dir.join("b.log");
        fs::write(&log_a, "a\n").unwrap();
        fs::write(&log_b, "b\n").unwrap();
        let store = SettingsStore::at(dir.join("quacktail.json"));

        let mut default_view = ViewConfig::new("placeholder.log");
        default_view.font.size = 21.0;
        default_view.font.family = Some("proportional".into());
        default_view.colors.background = Some(HexColor([1, 2, 3]));
        default_view.keywords.push(KeywordRule {
            keyword: "ERROR".into(),
            ..Default::default()
        });
        default_view.title_match_filename = true;
        let expected = default_view.to_defaults();

        // Save as Default updates in-memory settings: a new tab opened right
        // away uses them.
        let mut state = test_state(AppSettings::default(), Some(store.clone()));
        state.settings.defaults = expected.clone();
        state.persist_settings();
        state.open_path(log_a);
        assert_eq!(state.tabs.len(), 1);
        let tab = &state.tabs[0];
        assert_eq!(tab.config.font, default_view.font);
        assert_eq!(tab.config.colors, default_view.colors);
        assert_eq!(tab.config.keywords, default_view.keywords);
        assert!(tab.config.title_match_filename);

        // After restart the persisted defaults drive new tabs as well.
        let mut restarted = test_state(store.load(), Some(store));
        restarted.open_path(log_b);
        assert_eq!(restarted.tabs.len(), 1);
        let tab = &restarted.tabs[0];
        assert_eq!(tab.config.font, default_view.font);
        assert_eq!(tab.config.colors, default_view.colors);
        assert_eq!(tab.config.keywords, default_view.keywords);
        assert!(tab.config.title_match_filename);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_target_uses_pointer_rect_or_nearest() {
        let rects = vec![
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(40.0, 20.0)),
            egui::Rect::from_min_max(egui::pos2(50.0, 0.0), egui::pos2(90.0, 20.0)),
            egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(140.0, 20.0)),
        ];
        assert_eq!(drop_target(&rects, 10.0), Some(0));
        assert_eq!(drop_target(&rects, 45.0), Some(0));
        assert_eq!(drop_target(&rects, 70.0), Some(1));
        assert_eq!(drop_target(&rects, 130.0), Some(2));
        assert_eq!(drop_target(&[], 10.0), None);
    }
}
