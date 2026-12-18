// SPDX-License-Identifier: GPL-3.0-only
//! Platform settings locations.
//!
//! Windows uses `%LOCALAPPDATA%\QuackTail\quacktail.json`; macOS uses
//! `~/Library/Application Support/QuackTail/quacktail.json`; other Unix
//! systems use `$XDG_CONFIG_HOME/QuackTail/quacktail.json` (or
//! `~/.config/QuackTail/quacktail.json`).
//!
//! Portable mode: when a file named [`PORTABLE_MARKER`] or
//! [`SETTINGS_FILE_NAME`] sits next to the executable, settings, sessions and
//! logs live in that folder instead (see [`app_dir`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Directory name under the platform config location.
pub const APP_DIR_NAME: &str = "QuackTail";
/// Settings file name inside [`APP_DIR_NAME`].
pub const SETTINGS_FILE_NAME: &str = "quacktail.json";
/// Suffix appended to an unreadable settings file when it is set aside.
pub const CORRUPT_SUFFIX: &str = ".bad";
/// Marker file next to the executable that enables portable mode.
pub const PORTABLE_MARKER: &str = "portable";
/// Directory inside the app folder holding application and crash logs.
pub const LOGS_DIR_NAME: &str = "logs";

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

fn env_dir(key: &str) -> Option<PathBuf> {
    non_empty(std::env::var_os(key)).map(PathBuf::from)
}

/// Home directory for the Unix config fallbacks (unused on Windows, which
/// uses `%LOCALAPPDATA%`).
#[cfg(not(target_os = "windows"))]
fn home_dir() -> Option<PathBuf> {
    env_dir("HOME")
}

/// Directory next to the executable when it contains a portable marker
/// (`portable` or `quacktail.json`); `None` otherwise.
fn portable_dir_in(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = exe_dir?;
    if dir.join(PORTABLE_MARKER).exists() || dir.join(SETTINGS_FILE_NAME).exists() {
        Some(dir.to_path_buf())
    } else {
        None
    }
}

/// Directory holding QuackTail's settings file, or `None` when neither
/// portable mode nor the platform config directory can be determined.
pub fn app_dir() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    resolve_app_dir(&platform_app_dir(), exe_dir.as_deref())
}

fn resolve_app_dir(platform: &Option<PathBuf>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    portable_dir_in(exe_dir).or_else(|| platform.clone())
}

/// Platform-specific app directory, ignoring portable mode.
fn platform_app_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        env_dir("LOCALAPPDATA").map(|dir| dir.join(APP_DIR_NAME))
    }

    #[cfg(target_os = "macos")]
    {
        home_dir().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join(APP_DIR_NAME)
        })
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        env_dir("XDG_CONFIG_HOME")
            .or_else(|| home_dir().map(|home| home.join(".config")))
            .map(|dir| dir.join(APP_DIR_NAME))
    }
}

/// Directory holding QuackTail's settings, logs and default sessions.
pub fn config_dir() -> Option<PathBuf> {
    app_dir()
}

/// Directory holding daily application logs and crash logs.
pub fn logs_dir() -> Option<PathBuf> {
    app_dir().map(|dir| dir.join(LOGS_DIR_NAME))
}

/// Directory holding default session files.
pub fn sessions_dir() -> Option<PathBuf> {
    app_dir()
}

/// Full path of the settings file, or `None` when no config directory is known.
pub fn settings_file() -> Option<PathBuf> {
    app_dir().map(|dir| dir.join(SETTINGS_FILE_NAME))
}

/// Path where a corrupt settings file is moved: the file name with `.bad`
/// appended (e.g. `quacktail.json.bad`).
pub fn corrupt_path(settings_path: &Path) -> PathBuf {
    let mut name = settings_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(CORRUPT_SUFFIX);
    settings_path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_path_appends_bad_suffix() {
        let path = Path::new("/tmp/settings/quacktail.json");
        assert_eq!(
            corrupt_path(path),
            PathBuf::from("/tmp/settings/quacktail.json.bad")
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("quacktail-paths-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn portable_marker_next_to_exe_overrides_platform_dir() {
        let exe_dir = temp_dir("portable-marker");
        std::fs::write(exe_dir.join(PORTABLE_MARKER), b"").expect("write marker");
        let platform = Some(PathBuf::from("/fallback/app"));
        assert_eq!(
            resolve_app_dir(&platform, Some(&exe_dir)),
            Some(exe_dir.clone())
        );
        let _ = std::fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn portable_settings_file_next_to_exe_enables_portable_mode() {
        let exe_dir = temp_dir("portable-settings");
        std::fs::write(exe_dir.join(SETTINGS_FILE_NAME), b"{}").expect("write settings");
        assert_eq!(
            resolve_app_dir(&Some(PathBuf::from("/fallback/app")), Some(&exe_dir)),
            Some(exe_dir.clone())
        );
        let _ = std::fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn no_portable_marker_uses_platform_dir() {
        let exe_dir = temp_dir("no-portable");
        let platform = Some(PathBuf::from("/fallback/app"));
        assert_eq!(
            resolve_app_dir(&platform, Some(&exe_dir)),
            Some(PathBuf::from("/fallback/app"))
        );
        assert_eq!(resolve_app_dir(&None, None), None);
        let _ = std::fs::remove_dir_all(&exe_dir);
    }
}
