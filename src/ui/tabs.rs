// SPDX-License-Identifier: GPL-3.0-only
//! Tabs: `Tab` state, open/close lifecycle, tab bar, watcher creation and the
//! non-blocking native Open dialog.

use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::thread::JoinHandle;
use std::time::Instant;

use eframe::egui::{self, Key, Modifiers, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::config::{ViewConfig, ViewDefaults};
use crate::engine::watch::LogWatcher;
use crate::engine::LogFile;
use crate::filter::FilterIndex;
use crate::highlight::Highlighter;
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
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: |state| state.close_active_tab(),
        menu: Some(MenuPlacement::new(Menu::File, 20)),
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
    /// Background filtered line index for the quick keyword bar.
    pub(crate) filter: Option<FilterIndex>,
    /// Last quick-filter start error (for example while the file indexes).
    pub(crate) filter_error: Option<String>,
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
            filter: None,
            filter_error: None,
        }
    }

    pub(crate) fn display_name(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }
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

    pub(crate) fn open_path(&mut self, path: PathBuf) {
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
                let config = ViewConfig::with_defaults(&path, &ViewDefaults::default());
                self.tabs.push(Tab::new(id, path, log, watcher, config));
                self.active = Some(self.tabs.len() - 1);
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
            if active == index {
                self.active = Some(index.min(self.tabs.len() - 1));
            } else if active > index {
                self.active = Some(active - 1);
            }
        }
    }

    pub(crate) fn close_active_tab(&mut self) {
        if let Some(index) = self.active {
            self.close_tab(index);
        }
    }
}

pub(crate) fn tab_bar_ui(ui: &mut Ui, state: &mut UiState) {
    let mut activate = None;
    let mut close = None;
    let mut open = false;

    egui::ScrollArea::horizontal()
        .id_salt("quacktail_tab_bar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, tab) in state.tabs.iter().enumerate() {
                    let selected = state.active == Some(index);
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
        state.active = Some(index);
    }
    if let Some(index) = close {
        state.close_tab(index);
    }
    if open {
        state.run_action(OPEN_FILE);
    }
}
