// SPDX-License-Identifier: GPL-3.0-only
//! Open Wildcard Monitor dialog (File > Open Wildcard Monitor..., Ctrl+Shift+O).
//!
//! The dialog collects one wildcard path (directory + file name pattern with
//! `*`/`?`) with a Browse button, then opens it as a tab. `LogFile` resolves the
//! newest matching file, switches to newer matches and reports a waiting state
//! when nothing matches.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use eframe::egui::{self, Key, Modifiers};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::engine::wildcard::WildcardPath;
use crate::ui::UiState;

pub(crate) const OPEN_WILDCARD_MONITOR: ActionId = ActionId("file.open_wildcard_monitor");
const DIALOG_STATE_ID: &str = "quacktail_wildcard_dialog";

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: OPEN_WILDCARD_MONITOR,
        label: "Open Wildcard Monitor...",
        shortcut: Some(Shortcut::new(
            Modifiers::COMMAND.plus(Modifiers::SHIFT),
            Key::O,
        )),
        enabled: |_| true,
        run: |state| open_dialog(&state.ctx),
        menu: Some(MenuPlacement::new(Menu::File, 15)),
    });
}

struct BrowseJob {
    receiver: Receiver<Option<PathBuf>>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
struct DialogState {
    open: bool,
    path: String,
    error: Option<String>,
    focus_text: bool,
    browse: Option<BrowseJob>,
}

fn lock_state(state: &Mutex<DialogState>) -> MutexGuard<'_, DialogState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn dialog_state(ctx: &egui::Context) -> Arc<Mutex<DialogState>> {
    let id = egui::Id::new(DIALOG_STATE_ID);
    if let Some(state) = ctx.data(|data| data.get_temp::<Arc<Mutex<DialogState>>>(id)) {
        return state;
    }
    let state = Arc::new(Mutex::new(DialogState::default()));
    ctx.data_mut(|data| data.insert_temp(id, Arc::clone(&state)));
    state
}

/// Validates the dialog text and returns the wildcard pattern path.
pub(crate) fn validate_pattern_input(input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter the path to monitor (wildcards allowed, e.g. *.log).".to_owned());
    }
    let pattern = PathBuf::from(trimmed);
    if !crate::engine::wildcard::has_wildcard(&pattern) {
        return Err("Include at least one wildcard (* or ?), for example *.log.".to_owned());
    }
    WildcardPath::new(&pattern)?;
    Ok(pattern)
}

fn open_dialog(ctx: &egui::Context) {
    let shared = dialog_state(ctx);
    let mut dialog = lock_state(&shared);
    dialog.open = true;
    dialog.error = None;
    dialog.focus_text = true;
    ctx.request_repaint();
}

fn start_browse(ctx: &egui::Context, current_path: &str) {
    let shared = dialog_state(ctx);
    {
        let mut dialog = lock_state(&shared);
        if dialog.browse.is_some() {
            return;
        }
        dialog.error = None;
    }

    let path = Path::new(current_path);
    let initial_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let initial_file = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let (sender, receiver) = mpsc::channel();
    let repaint_ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("quacktail-wildcard-browse".to_owned())
        .spawn(move || {
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title("Select a file pattern to monitor (wildcards allowed)");
            if let Some(dir) = initial_dir {
                dialog = dialog.set_directory(dir);
            }
            if let Some(file) = initial_file {
                dialog = dialog.set_file_name(file);
            }
            let chosen = pollster::block_on(dialog.pick_file());
            let path = chosen.as_ref().map(|handle| handle.path().to_path_buf());
            drop(chosen);
            let _ = sender.send(path);
            repaint_ctx.request_repaint();
        });
    match spawned {
        Ok(thread) => {
            let mut dialog = lock_state(&shared);
            if dialog.open {
                dialog.browse = Some(BrowseJob { receiver, thread });
            } else {
                // Dialog was closed while the picker was starting; keep no stale job.
                drop(dialog);
                let _ = thread.join();
            }
        }
        Err(err) => {
            let mut dialog = lock_state(&shared);
            dialog.error = Some(format!("Could not open file dialog: {err}"));
        }
    }
}

/// Draws the dialog (when open) and handles Browse / Open / Cancel.
pub(crate) fn window(ctx: &egui::Context, state: &mut UiState) {
    let shared = dialog_state(ctx);

    // Poll the asynchronous Browse dialog before drawing.
    {
        let mut dialog = lock_state(&shared);
        if let Some(job) = &dialog.browse {
            match job.receiver.try_recv() {
                Ok(choice) => {
                    if let Some(job) = dialog.browse.take() {
                        let _ = job.thread.join();
                    }
                    if let Some(path) = choice {
                        dialog.path = path.display().to_string();
                        dialog.error = None;
                        dialog.focus_text = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    if let Some(job) = dialog.browse.take() {
                        let _ = job.thread.join();
                    }
                    dialog.error = Some("File dialog closed unexpectedly".to_owned());
                }
            }
        }
    }

    let mut dialog = lock_state(&shared);
    if !dialog.open {
        return;
    }

    let mut confirm = false;
    let mut cancel = false;
    let mut browse = false;
    let mut open = dialog.open;
    let response = egui::Window::new("Open Wildcard Monitor")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .show(ctx, |ui| {
            ui.label("Path pattern (wildcards * and ? allowed, e.g. C:\\logs\\service-*.log):");
            ui.add_space(4.0);
            let mut path_changed = false;
            let text_response = ui.add(
                egui::TextEdit::singleline(&mut dialog.path)
                    .desired_width(440.0)
                    .hint_text("C:\\logs\\*.log"),
            );
            if dialog.focus_text {
                text_response.request_focus();
                dialog.focus_text = false;
            }
            path_changed |= text_response.changed();
            if path_changed {
                dialog.error = None;
            }
            if text_response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                confirm = true;
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(dialog.browse.is_none(), egui::Button::new("Browse..."))
                    .clicked()
                {
                    browse = true;
                }
                if dialog.browse.is_some() {
                    ui.spinner();
                    ui.label("Choosing file...");
                } else {
                    ui.label("Edit the chosen file name to add wildcards.");
                }
            });
            if let Some(error) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });

    if !open || cancel {
        dialog.open = false;
        dialog.error = None;
    }
    if response.is_none() && !confirm && !cancel {
        // Window was closed with its title-bar close button.
        dialog.open = false;
    }

    let current_path = dialog.path.clone();
    let mut pattern_to_open: Option<PathBuf> = None;
    if confirm {
        match validate_pattern_input(&dialog.path) {
            Ok(pattern) => pattern_to_open = Some(pattern),
            Err(err) => dialog.error = Some(err),
        }
    }
    if browse {
        // Release the lock before spawning/polling the picker lazily.
        drop(dialog);
        start_browse(ctx, &current_path);
        return;
    }
    if let Some(pattern) = pattern_to_open {
        dialog.open = false;
        dialog.error = None;
        dialog.path = pattern.display().to_string();
        drop(dialog);
        state.open_path(pattern);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_pattern_input_requires_path_and_wildcard() {
        assert!(validate_pattern_input("   ").is_err());
        assert!(validate_pattern_input("/logs/app.log").is_err());
        assert_eq!(
            validate_pattern_input("  /logs/service-*.log  ").unwrap(),
            PathBuf::from("/logs/service-*.log")
        );
        assert_eq!(
            validate_pattern_input("service-?.log").unwrap(),
            PathBuf::from("service-?.log")
        );
    }
}
