// SPDX-License-Identifier: GPL-3.0-only
//! Recently opened files and sessions: newest first, capped at 10, stored in
//! `quacktail.json` under `recent_files`.

use std::path::{Path, PathBuf};

use crate::ui::UiState;

/// Maximum number of entries kept in the Recent list.
pub const MAX_RECENT: usize = 10;

/// Insert `path` at the front (deduplicating) and keep the list capped.
pub fn record_recent_path(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|existing| existing != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(MAX_RECENT);
}

/// Removes recent entries whose target no longer exists; returns how many were
/// removed (mirrors the cleanup done on exit).
pub fn cleanup_missing_recent(recent: &mut Vec<PathBuf>) -> usize {
    let before = recent.len();
    recent.retain(|path| path.exists());
    before - recent.len()
}

/// Converts a path to an absolute path using the current working directory;
/// kept lexically simple so Windows paths do not gain `\\?\` prefixes.
pub fn normalize_recent_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

pub(crate) fn record_recent(state: &mut UiState, path: &Path) {
    let path = normalize_recent_path(path);
    record_recent_path(&mut state.settings.recent_files, &path);
    state.persist_settings();
}

pub(crate) fn clear_recent(state: &mut UiState) {
    state.settings.recent_files.clear();
    state.persist_settings();
}

pub(crate) fn remove_recent(state: &mut UiState, path: &Path) {
    state.settings.recent_files.retain(|entry| entry != path);
    state.persist_settings();
}

/// Opens a Recent entry. A missing entry is reported and removed; an opened
/// file or session becomes the newest entry again.
pub(crate) fn pick_recent(state: &mut UiState, path: &Path) {
    if !path.exists() {
        state.open_error = Some(format!(
            "The file '{}' cannot be opened because it no longer exists; removed from Recent.",
            path.display()
        ));
        remove_recent(state, path);
        return;
    }
    if crate::session::is_session_file(path) {
        crate::session::open_session_paths(state, &[path.to_path_buf()]);
        return;
    }
    state.open_path(path.to_path_buf());
    let opened = state.tabs.iter().any(|tab| tab.path == path);
    if !opened {
        if state.open_error.is_none() {
            state.open_error = Some(format!("Could not open {}", path.display()));
        }
        remove_recent(state, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("quacktail-recent-test-{}-{id}", std::process::id()));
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

    #[test]
    fn record_moves_to_front_dedups_and_caps() {
        let mut recent = Vec::new();
        for index in 0..12 {
            record_recent_path(&mut recent, Path::new(&format!("/logs/{index}.log")));
        }
        assert_eq!(recent.len(), MAX_RECENT);
        assert_eq!(recent[0], PathBuf::from("/logs/11.log"));
        assert_eq!(recent[MAX_RECENT - 1], PathBuf::from("/logs/2.log"));

        record_recent_path(&mut recent, Path::new("/logs/5.log"));
        assert_eq!(recent.len(), MAX_RECENT);
        assert_eq!(recent[0], PathBuf::from("/logs/5.log"));
        assert_eq!(
            recent
                .iter()
                .filter(|path| *path == Path::new("/logs/5.log"))
                .count(),
            1
        );
    }

    #[test]
    fn cleanup_drops_only_missing_entries() {
        let dir = TempDir::new();
        let present = dir.path.join("present.log");
        let missing = dir.path.join("missing.log");
        fs::write(&present, "line\n").unwrap();
        let mut recent = vec![present.clone(), missing];
        let removed = cleanup_missing_recent(&mut recent);
        assert_eq!(removed, 1);
        assert_eq!(recent, vec![present]);
    }

    #[test]
    fn normalize_keeps_absolute_paths_and_makes_relative_absolute() {
        let absolute = if cfg!(windows) {
            PathBuf::from(r"C:\logs\a.log")
        } else {
            PathBuf::from("/logs/a.log")
        };
        assert_eq!(normalize_recent_path(&absolute), absolute);
        let relative = normalize_recent_path(Path::new("relative.log"));
        assert!(relative.is_absolute());
        assert!(relative.ends_with("relative.log"));
    }
}
