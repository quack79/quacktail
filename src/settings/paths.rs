// SPDX-License-Identifier: GPL-3.0-only
//! Platform settings locations.
//!
//! Windows uses `%LOCALAPPDATA%\QuackTail\quacktail.json`; macOS uses
//! `~/Library/Application Support/QuackTail/quacktail.json`; other Unix
//! systems use `$XDG_CONFIG_HOME/QuackTail/quacktail.json` (or
//! `~/.config/QuackTail/quacktail.json`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Directory name under the platform config location.
pub const APP_DIR_NAME: &str = "QuackTail";
/// Settings file name inside [`APP_DIR_NAME`].
pub const SETTINGS_FILE_NAME: &str = "quacktail.json";
/// Suffix appended to an unreadable settings file when it is set aside.
pub const CORRUPT_SUFFIX: &str = ".bad";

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

/// Directory holding QuackTail's settings file, or `None` when the platform
/// config directory cannot be determined.
pub fn config_dir() -> Option<PathBuf> {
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

/// Full path of the settings file, or `None` when no config directory is known.
pub fn settings_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(SETTINGS_FILE_NAME))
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
}
