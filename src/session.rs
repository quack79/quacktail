// SPDX-License-Identifier: GPL-3.0-only
//! Sessions: save/open/close `.qtsession` JSON files, restore the last session
//! at startup and save it on exit.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::thread::JoinHandle;

use eframe::egui;

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::config::SessionConfig;
use crate::ui::UiState;

pub(crate) const OPEN_SESSION: ActionId = ActionId("file.open_session");
pub(crate) const SAVE_SESSION: ActionId = ActionId("file.save_session");
pub(crate) const CLOSE_SESSION: ActionId = ActionId("file.close_session");

/// File extension for saved sessions.
pub const SESSION_EXTENSION: &str = "qtsession";

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: OPEN_SESSION,
        label: "Open Session...",
        shortcut: None,
        enabled: |_| true,
        run: |state| pick_and_open_sessions(state),
        menu: Some(MenuPlacement::new(Menu::File, 12)),
    });
    registry.register(Action {
        id: SAVE_SESSION,
        label: "Save Session...",
        shortcut: None,
        enabled: |_| true,
        run: |state| pick_and_save_session(state),
        menu: Some(MenuPlacement::new(Menu::File, 14)),
    });
    registry.register(Action {
        id: CLOSE_SESSION,
        label: "Close Session",
        shortcut: None,
        enabled: |state| !state.tabs.is_empty(),
        run: |state| {
            state.close_all_tabs();
            state.status_note = None;
        },
        menu: Some(MenuPlacement::new(Menu::File, 16)),
    });
}

/// Pure session-file logic and validation helpers.
pub fn session_file_suffix() -> String {
    format!(".{SESSION_EXTENSION}")
}

/// Whether `path` looks like a session file (by extension).
pub fn is_session_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(SESSION_EXTENSION))
}

/// Adds the `.qtsession` extension when the chosen path has none.
pub fn ensure_session_extension(path: &Path) -> PathBuf {
    if path.extension().is_some() {
        path.to_path_buf()
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{SESSION_EXTENSION}"));
        path.with_file_name(name)
    }
}

/// Resolves relative view paths against `base_dir`, preserving filename
/// wildcard components (`service-*.log`).
pub fn resolve_view_paths(config: &mut SessionConfig, base_dir: &Path) {
    for view in &mut config.views {
        if view.path.is_relative() {
            view.path = base_dir.join(&view.path);
        }
    }
}

/// Writes `config` as pretty JSON to `path` atomically (sibling temp file then
/// rename) so an interrupted save leaves any existing session intact. Relative
/// view paths are stored absolute so the session means the same logs wherever
/// it is reopened.
pub fn save_session_file(path: &Path, config: &SessionConfig) -> Result<(), String> {
    let mut config = config.clone();
    if let Ok(cwd) = std::env::current_dir() {
        resolve_view_paths(&mut config, &cwd);
    }
    let mut data = serde_json::to_vec_pretty(&config)
        .map_err(|err| format!("Could not serialize session: {err}"))?;
    data.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("Could not create {}: {err}", parent.display()))?;
        }
    }
    crate::settings::store::write_atomic(path, &data)
        .map_err(|err| format!("Could not write {}: {err}", path.display()))
}

/// Reads a session file and resolves its relative paths against its folder.
pub fn load_session_file(path: &Path) -> Result<SessionConfig, String> {
    let bytes = fs::read(path).map_err(|err| format!("Could not read session: {err}"))?;
    let mut config: SessionConfig = serde_json::from_slice(&bytes)
        .map_err(|err| format!("Not a valid QuackTail session file: {err}"))?;
    let base_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    resolve_view_paths(&mut config, base_dir);
    Ok(config)
}

/// Removes views whose log file no longer exists, keeping the selected tab
/// index adjusted to the remaining views. Returns the skipped paths.
pub fn remove_unavailable_views(config: &mut SessionConfig) -> Vec<PathBuf> {
    let selected = config.selected_tab;
    let mut kept = Vec::with_capacity(config.views.len());
    let mut skipped = Vec::new();
    let mut new_selected = None;
    for (index, view) in config.views.drain(..).enumerate() {
        if view.path.exists() || crate::engine::wildcard::has_wildcard(&view.path) {
            if index == selected {
                new_selected = Some(kept.len());
            }
            kept.push(view);
        } else {
            skipped.push(view.path);
        }
    }
    config.views = kept;
    if !config.views.is_empty() {
        if let Some(index) = new_selected {
            config.selected_tab = index;
        } else {
            config.selected_tab = selected.min(config.views.len() - 1);
        }
    } else {
        config.selected_tab = 0;
    }
    skipped
}

/// A one-line status note describing skipped missing files.
pub fn skipped_note(skipped: &[PathBuf]) -> String {
    let names: Vec<String> = skipped
        .iter()
        .take(3)
        .map(|path| {
            path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let more = skipped.len().saturating_sub(names.len());
    let suffix = if more > 0 {
        format!(" (+{more} more)")
    } else {
        String::new()
    };
    format!(
        "Skipped {} missing file(s): {}{}",
        skipped.len(),
        names.join(", "),
        suffix
    )
}

/// Snapshot of the current views, selection, layout and window flags. Relative
/// tab paths are made absolute so the snapshot keeps pointing at the same logs.
pub(crate) fn build_session_config(state: &UiState) -> SessionConfig {
    let views = state
        .tabs
        .iter()
        .map(|tab| {
            let mut config = tab.config.clone();
            config.path = tab.path.clone();
            config
        })
        .collect();
    let selected_tab = state
        .active
        .unwrap_or(0)
        .min(state.tabs.len().saturating_sub(1));
    let mut config = SessionConfig {
        views,
        selected_tab,
        layout: state.layout,
        always_on_top: state.always_on_top,
    };
    if let Ok(cwd) = std::env::current_dir() {
        resolve_view_paths(&mut config, &cwd);
    }
    config
}

/// Adds the session's views as tabs, restores layout/always-on-top and selects
/// the saved tab. Missing files are skipped and reported in the status bar.
/// Returns view-open failures for batch reports.
pub(crate) fn apply_session_config(state: &mut UiState, mut config: SessionConfig) -> Vec<String> {
    let skipped = remove_unavailable_views(&mut config);
    let mut opened_indices = Vec::new();
    let mut open_errors = Vec::new();
    for view in config.views {
        match state.open_tab_with_config(view) {
            Ok(index) => opened_indices.push(index),
            Err(error) => open_errors.push(error),
        }
    }
    if !opened_indices.is_empty() {
        let selected = config
            .selected_tab
            .min(opened_indices.len().saturating_sub(1));
        if let Some(&index) = opened_indices.get(selected) {
            state.activate_tab(index);
        }
    }
    state.layout = config.layout;
    state.set_always_on_top(config.always_on_top);
    if !skipped.is_empty() {
        state.status_note = Some(skipped_note(&skipped));
    }
    if !open_errors.is_empty() {
        state.open_error = Some(open_errors.join("; "));
    }
    open_errors
}

/// Restores the last saved session at startup (no command-line files).
pub(crate) fn restore_last_session(state: &mut UiState) {
    let Some(config) = state.settings.last_session.clone() else {
        return;
    };
    apply_session_config(state, config);
}

struct DialogWorker<T> {
    receiver: mpsc::Receiver<T>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct SessionState {
    save_dialog: Option<DialogWorker<Option<PathBuf>>>,
    open_dialog: Option<DialogWorker<Option<Vec<PathBuf>>>>,
    report: Option<String>,
}

fn spawn_dialog<T: Send + 'static>(
    name: &str,
    ctx: &egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<DialogWorker<T>, String> {
    let (sender, receiver) = mpsc::channel();
    let repaint_ctx = ctx.clone();
    let thread = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let value = work();
            let _ = sender.send(value);
            repaint_ctx.request_repaint();
        })
        .map_err(|err| format!("Could not start dialog thread: {err}"))?;
    Ok(DialogWorker { receiver, thread })
}

fn poll_worker<T>(slot: &mut Option<DialogWorker<T>>) -> Option<T> {
    let worker = slot.as_mut()?;
    match worker.receiver.try_recv() {
        Ok(value) => {
            if let Some(worker) = slot.take() {
                let _ = worker.thread.join();
            }
            Some(value)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            if let Some(worker) = slot.take() {
                let _ = worker.thread.join();
            }
            None
        }
    }
}

fn pick_and_save_session(state: &mut UiState) {
    if state.session.save_dialog.is_some() {
        return;
    }
    let ctx = state.ctx.clone();
    let spawned = spawn_dialog("quacktail-save-session-dialog", &ctx, move || {
        // Build and await the native dialog on the worker thread.
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("QuackTail session", &[SESSION_EXTENSION])
            .set_file_name(format!("session{}", session_file_suffix()))
            .save_file();
        pollster::block_on(dialog).map(|handle| handle.path().to_path_buf())
    });
    match spawned {
        Ok(worker) => state.session.save_dialog = Some(worker),
        Err(error) => state.open_error = Some(format!("Could not open save dialog: {error}")),
    }
}

fn pick_and_open_sessions(state: &mut UiState) {
    if state.session.open_dialog.is_some() {
        return;
    }
    let ctx = state.ctx.clone();
    let spawned = spawn_dialog("quacktail-open-session-dialog", &ctx, move || {
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("QuackTail session", &[SESSION_EXTENSION])
            .pick_files();
        pollster::block_on(dialog).map(|handles| {
            handles
                .iter()
                .map(|handle| handle.path().to_path_buf())
                .collect::<Vec<_>>()
        })
    });
    match spawned {
        Ok(worker) => state.session.open_dialog = Some(worker),
        Err(error) => state.open_error = Some(format!("Could not open session dialog: {error}")),
    }
}

fn save_session_to_path(state: &mut UiState, path: &Path) {
    let path = ensure_session_extension(path);
    let config = build_session_config(state);
    match save_session_file(&path, &config) {
        Ok(()) => {
            state.status_note = Some(format!("Saved session to {}", path.display()));
        }
        Err(error) => state.open_error = Some(error),
    }
}

/// Opens session file(s) through the shared loader: full view options (titles,
/// fonts, colours, rules, encoding, quick filters), layout, always-on-top and
/// selected tab, recording each opened session in Recent. Used by file dialogs,
/// Recent and command-line/forwarded launches.
pub(crate) fn open_session_paths(state: &mut UiState, paths: &[PathBuf]) {
    let total = paths.len();
    let mut loaded = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for path in paths {
        match load_session_file(path) {
            Ok(config) => {
                loaded += 1;
                let open_errors = apply_session_config(state, config);
                crate::recent::record_recent(state, path);
                if !open_errors.is_empty() {
                    failures.push(format!(
                        "{}\n  Reason: {}",
                        path.display(),
                        open_errors.join("; ")
                    ));
                }
            }
            Err(reason) => {
                failures.push(format!("{}\n  Reason: {reason}", path.display()));
            }
        }
    }
    if !failures.is_empty() && total > 1 {
        let report = format!(
            "{total} session(s) selected: {loaded} succeeded, {} failed.\n\nFailure details:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
        state.session.report = Some(report);
    } else if let Some(failure) = failures.first() {
        state.session.report = Some(format!("Could not open the session file:\n\n{failure}"));
    }
}

/// Polls background dialog threads and applies their results.
pub(crate) fn poll_session(state: &mut UiState) {
    if let Some(Some(path)) = poll_worker(&mut state.session.save_dialog) {
        save_session_to_path(state, &path);
    }
    if let Some(Some(paths)) = poll_worker(&mut state.session.open_dialog) {
        if !paths.is_empty() {
            open_session_paths(state, &paths);
        }
    }
}

/// Draws the batch open-session failure summary window, if any.
pub(crate) fn report_window(session: &mut SessionState, ctx: &egui::Context) {
    let Some(report) = session.report.clone() else {
        return;
    };
    let mut open = true;
    let mut close = false;
    egui::Window::new("Open Session Results")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            for line in report.lines() {
                ui.label(line);
            }
            ui.add_space(6.0);
            if ui.button("OK").clicked() {
                close = true;
            }
        });
    if close || !open {
        session.report = None;
    }
}

/// Saves the current session into settings and persists `quacktail.json`.
pub(crate) fn save_last_session(state: &mut UiState) {
    state.settings.last_session = Some(build_session_config(state));
    crate::recent::cleanup_missing_recent(&mut state.settings.recent_files);
    state.persist_settings();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{HexColor, LayoutMode, ViewConfig};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quacktail-session-test-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_session(dir: &Path) -> SessionConfig {
        let mut first = ViewConfig::new(dir.join("app.log"));
        first.title = Some("App".into());
        first.colors.background = Some(HexColor([1, 2, 3]));
        let second = ViewConfig::new(dir.join("other.log"));
        SessionConfig {
            views: vec![first, second],
            selected_tab: 1,
            layout: LayoutMode::TileVertical,
            always_on_top: true,
        }
    }

    #[test]
    fn session_round_trip_preserves_views_and_flags() {
        let dir = TempDir::new();
        let file = dir.path.join("test.qtsession");
        let config = sample_session(&dir.path);
        save_session_file(&file, &config).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"title\": \"App\""));
        assert!(text.contains("tile_vertical"));
        let loaded = load_session_file(&file).unwrap();
        assert_eq!(loaded, config);
        // Pretty JSON, not a binary blob.
        assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
    }

    #[test]
    fn relative_paths_resolve_against_session_folder() {
        let dir = TempDir::new();
        let nested = dir.path.join("sessions");
        fs::create_dir_all(&nested).unwrap();
        let log = nested.join("local.log");
        fs::write(&log, "line\n").unwrap();
        let mut config = SessionConfig::default();
        config.views.push(ViewConfig::new("local.log"));
        config.views.push(ViewConfig::new(&log));
        let file = nested.join("relative.qtsession");
        // Legacy/hand-written session JSON with relative paths still resolves
        // against the folder holding the session file.
        fs::write(&file, serde_json::to_vec_pretty(&config).unwrap()).unwrap();

        let loaded = load_session_file(&file).unwrap();
        assert_eq!(loaded.views[0].path, log);
        assert_eq!(loaded.views[1].path, log);
    }

    #[test]
    fn saving_session_resolves_relative_paths_to_absolute() {
        let dir = TempDir::new();
        let other = dir.path.join("other");
        fs::create_dir_all(&other).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let mut config = SessionConfig::default();
        config.views.push(ViewConfig::new("logs/app.log"));
        config.views.push(ViewConfig::new("logs/service-*.log"));
        let file = other.join("saved.qtsession");
        save_session_file(&file, &config).unwrap();

        let loaded = load_session_file(&file).unwrap();
        assert_eq!(loaded.views[0].path, cwd.join("logs/app.log"));
        assert_eq!(
            loaded.views[1].path,
            cwd.join("logs/service-*.log"),
            "wildcard filename components are preserved"
        );
        let raw = fs::read_to_string(&file).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(
            Path::new(json["views"][0]["path"].as_str().unwrap()).is_absolute(),
            "saved JSON stores an absolute path: {raw}"
        );
    }

    #[test]
    fn build_session_config_absolutizes_relative_tab_paths() {
        let dir = TempDir::new();
        let log = dir.path.join("app.log");
        fs::write(&log, "line\n").unwrap();
        let mut state = crate::ui::test_state(crate::config::AppSettings::default(), None);
        state.open_path(log.clone());
        state.tabs[0].path = PathBuf::from("rel/change-*.log");
        let config = build_session_config(&state);
        assert_eq!(
            config.views[0].path,
            std::env::current_dir().unwrap().join("rel/change-*.log")
        );
    }

    #[test]
    fn saving_over_existing_session_replaces_it_without_leftover_temp() {
        let dir = TempDir::new();
        let file = dir.path.join("existing.qtsession");
        let first = sample_session(&dir.path);
        save_session_file(&file, &first).unwrap();

        let mut second = sample_session(&dir.path);
        second.selected_tab = 0;
        second.views.pop();
        save_session_file(&file, &second).unwrap();

        assert_eq!(load_session_file(&file).unwrap(), second);
        let names: Vec<String> = fs::read_dir(&dir.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["existing.qtsession"]);
    }

    #[test]
    fn failed_session_save_leaves_no_temp_and_reports_error() {
        let dir = TempDir::new();
        // Parent path is a regular file, so creating the session directory fails.
        let blocker = dir.path.join("not-a-folder");
        fs::write(&blocker, "x").unwrap();
        let file = blocker.join("session.qtsession");
        let error = save_session_file(&file, &sample_session(&dir.path)).unwrap_err();
        assert!(error.contains("Could not create"), "{error}");
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "x");
    }

    #[test]
    fn open_session_file_applies_full_saved_view_settings() {
        let dir = TempDir::new();
        let log = dir.path.join("utf16.log");
        let mut bytes = Vec::new();
        for unit in "first\nsecond\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&log, bytes).unwrap();

        let mut view = ViewConfig::new(&log);
        view.encoding = Some("UTF-16 LE".into());
        view.title = Some("Custom title".into());
        view.font.size = 22.0;
        view.font.family = Some("proportional".into());
        view.colors.background = Some(HexColor([9, 8, 7]));
        view.keywords.push(crate::config::KeywordRule {
            keyword: "ERROR".into(),
            log_hit_counter: true,
            ..Default::default()
        });
        view.quick_keyword = "timeout".into();
        view.quick_filter = true;
        view.quick_highlight = true;
        let session = SessionConfig {
            views: vec![view.clone()],
            selected_tab: 0,
            layout: LayoutMode::TileVertical,
            always_on_top: true,
        };
        let file = dir.path.join("views.qtsession");
        save_session_file(&file, &session).unwrap();

        let mut state = crate::ui::test_state(crate::config::AppSettings::default(), None);
        open_session_paths(&mut state, std::slice::from_ref(&file));

        assert!(state.open_error.is_none(), "{:?}", state.open_error);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active, Some(0));
        assert_eq!(state.layout, LayoutMode::TileVertical);
        assert!(state.always_on_top);
        let tab = &state.tabs[0];
        assert_eq!(tab.config.title.as_deref(), Some("Custom title"));
        assert_eq!(tab.config.font, view.font);
        assert_eq!(tab.config.colors, view.colors);
        assert_eq!(tab.config.keywords, view.keywords);
        assert_eq!(tab.config.encoding.as_deref(), Some("UTF-16 LE"));
        assert_eq!(
            tab.log.forced_encoding(),
            Some(crate::engine::EncodingKind::Utf16Le)
        );
        assert!(tab.config.quick_filter);
        assert!(tab.config.quick_highlight);
        assert_eq!(tab.config.quick_keyword, "timeout");
        assert!(state
            .settings
            .recent_files
            .iter()
            .any(|entry| entry == &file));
    }

    #[test]
    fn open_session_paths_reports_missing_and_invalid_files() {
        let dir = TempDir::new();
        let mut state = crate::ui::test_state(crate::config::AppSettings::default(), None);
        let missing = dir.path.join("missing.qtsession");
        open_session_paths(&mut state, &[missing]);
        let report = state.session.report.take().unwrap();
        assert!(report.contains("Could not read session"), "{report}");

        let bad = dir.path.join("bad.qtsession");
        fs::write(&bad, "{ not json").unwrap();
        open_session_paths(&mut state, &[bad]);
        let report = state.session.report.take().unwrap();
        assert!(
            report.contains("Not a valid QuackTail session file"),
            "{report}"
        );
    }

    #[test]
    fn invalid_json_is_rejected_with_reason() {
        let dir = TempDir::new();
        let file = dir.path.join("bad.qtsession");
        fs::write(&file, "{ not json").unwrap();
        let error = load_session_file(&file).unwrap_err();
        assert!(
            error.contains("Not a valid QuackTail session file"),
            "{error}"
        );

        let missing = load_session_file(&dir.path.join("missing.qtsession")).unwrap_err();
        assert!(missing.contains("Could not read session"), "{missing}");
    }

    #[test]
    fn missing_files_are_removed_and_selection_adjusted() {
        let dir = TempDir::new();
        let present_a = dir.path.join("a.log");
        let present_b = dir.path.join("b.log");
        fs::write(&present_a, "a\n").unwrap();
        fs::write(&present_b, "b\n").unwrap();
        let missing = dir.path.join("gone.log");
        let mut config = SessionConfig {
            views: vec![
                ViewConfig::new(&missing),
                ViewConfig::new(&present_a),
                ViewConfig::new(&present_b),
            ],
            selected_tab: 2,
            ..SessionConfig::default()
        };
        let skipped = remove_unavailable_views(&mut config);
        assert_eq!(skipped, vec![missing]);
        assert_eq!(config.views.len(), 2);
        assert_eq!(config.views[0].path, present_a);
        assert_eq!(config.selected_tab, 1);

        // Selected tab itself removed and clamped onto the remaining views.
        let mut config = SessionConfig {
            views: vec![
                ViewConfig::new(&present_a),
                ViewConfig::new(dir.path.join("gone2.log")),
                ViewConfig::new(&present_b),
            ],
            selected_tab: 1,
            ..SessionConfig::default()
        };
        let skipped = remove_unavailable_views(&mut config);
        assert_eq!(skipped.len(), 1);
        assert_eq!(config.views.len(), 2);
        assert_eq!(config.selected_tab, 1);

        // All views removed resets selection.
        let mut config = SessionConfig {
            views: vec![ViewConfig::new(dir.path.join("gone3.log"))],
            selected_tab: 0,
            ..SessionConfig::default()
        };
        assert_eq!(remove_unavailable_views(&mut config).len(), 1);
        assert!(config.views.is_empty());
        assert_eq!(config.selected_tab, 0);
    }

    #[test]
    fn wildcard_monitors_survive_missing_file_cleanup() {
        let dir = TempDir::new();
        let star = dir.path.join("service-*.log");
        let question = dir.path.join("worker-?.log");
        let missing = dir.path.join("gone.log");
        let mut config = SessionConfig {
            views: vec![
                ViewConfig::new(&star),
                ViewConfig::new(&question),
                ViewConfig::new(&missing),
            ],
            selected_tab: 1,
            ..SessionConfig::default()
        };
        let skipped = remove_unavailable_views(&mut config);
        assert_eq!(skipped, vec![missing]);
        assert_eq!(config.views.len(), 2);
        assert_eq!(config.views[0].path, star);
        assert_eq!(config.views[1].path, question);
        assert_eq!(config.selected_tab, 1);
    }

    #[test]
    fn skipped_note_summarises_missing_files() {
        let note = skipped_note(&[
            PathBuf::from("/a/one.log"),
            PathBuf::from("/b/two.log"),
            PathBuf::from("/c/three.log"),
            PathBuf::from("/d/four.log"),
        ]);
        assert_eq!(
            note,
            "Skipped 4 missing file(s): one.log, two.log, three.log (+1 more)"
        );
        assert_eq!(
            skipped_note(&[PathBuf::from("/a/one.log")]),
            "Skipped 1 missing file(s): one.log"
        );
    }

    #[test]
    fn extension_helpers() {
        assert!(is_session_file(Path::new("/tmp/a.QTSESSION")));
        assert!(!is_session_file(Path::new("/tmp/a.log")));
        assert_eq!(
            ensure_session_extension(Path::new("/tmp/foo")),
            PathBuf::from("/tmp/foo.qtsession")
        );
        assert_eq!(
            ensure_session_extension(Path::new("/tmp/foo.qtsession")),
            PathBuf::from("/tmp/foo.qtsession")
        );
        assert_eq!(
            ensure_session_extension(Path::new("/tmp/foo.json")),
            PathBuf::from("/tmp/foo.json")
        );
    }
}
