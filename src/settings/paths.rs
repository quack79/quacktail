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
//! logs live in that folder instead (see [`app_dir`]). On macOS, an executable
//! inside `<Name>.app/Contents/MacOS` looks for those markers beside the
//! `.app` bundle (its containing folder), never inside `Contents/MacOS`.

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

/// Returns the containing folder of a macOS `.app` bundle when `exe_dir` is
/// `<...>/<Name>.app/Contents/MacOS`; `None` for any other layout.
fn macos_bundle_parent(exe_dir: &Path) -> Option<&Path> {
    if exe_dir.file_name()? != "MacOS" {
        return None;
    }
    let contents = exe_dir.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    let bundle_name = bundle.file_name()?.to_string_lossy();
    if bundle_name.len() <= ".app".len() || !bundle_name.ends_with(".app") {
        return None;
    }
    bundle.parent()
}

/// Directory whose portable markers apply to an executable in `exe_dir`.
/// Inside a macOS `.app` bundle this is the folder containing the bundle;
/// otherwise it is the executable's own directory.
fn portable_marker_dir(exe_dir: &Path, macos: bool) -> PathBuf {
    if macos {
        if let Some(parent) = macos_bundle_parent(exe_dir) {
            return parent.to_path_buf();
        }
    }
    exe_dir.to_path_buf()
}

/// Folder holding portable markers when it contains `portable` or
/// `quacktail.json`; `None` otherwise.
fn portable_dir_in(exe_dir: Option<&Path>, macos: bool) -> Option<PathBuf> {
    let dir = portable_marker_dir(exe_dir?, macos);
    if dir.join(PORTABLE_MARKER).exists() || dir.join(SETTINGS_FILE_NAME).exists() {
        Some(dir)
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
    resolve_app_dir_for(platform, exe_dir, cfg!(target_os = "macos"))
}

fn resolve_app_dir_for(
    platform: &Option<PathBuf>,
    exe_dir: Option<&Path>,
    macos: bool,
) -> Option<PathBuf> {
    portable_dir_in(exe_dir, macos).or_else(|| platform.clone())
}

/// Platform-specific app directory, ignoring portable mode.
fn platform_app_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        env_dir("LOCALAPPDATA").map(|dir| dir.join(APP_DIR_NAME))
    }

    #[cfg(target_os = "macos")]
    {
        home_dir().map(|home| macos_app_dir(&home))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        env_dir("XDG_CONFIG_HOME")
            .or_else(|| home_dir().map(|home| home.join(".config")))
            .map(|dir| dir.join(APP_DIR_NAME))
    }
}

/// macOS settings location under `~/Library/Application Support/QuackTail`.
#[cfg(target_os = "macos")]
fn macos_app_dir(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join(APP_DIR_NAME)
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

    #[test]
    fn macos_bundle_looks_for_markers_beside_app_not_inside_contents() {
        let root = temp_dir("app-bundle");
        let bundle = root.join("QuackTail.app");
        let exe_dir = bundle.join("Contents").join("MacOS");
        std::fs::create_dir_all(&exe_dir).expect("create bundle dirs");
        let platform = Some(PathBuf::from("/fallback/app"));

        // No marker anywhere: fall back to the platform directory.
        assert_eq!(
            resolve_app_dir_for(&platform, Some(&exe_dir), true),
            platform
        );

        // A marker inside Contents/MacOS must be ignored.
        std::fs::write(exe_dir.join(PORTABLE_MARKER), b"").expect("write inner marker");
        assert_eq!(
            resolve_app_dir_for(&platform, Some(&exe_dir), true),
            platform
        );

        // A marker beside the .app bundle enables portable mode there.
        std::fs::write(root.join(PORTABLE_MARKER), b"").expect("write outer marker");
        assert_eq!(
            resolve_app_dir_for(&platform, Some(&exe_dir), true),
            Some(root.clone())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn macos_non_bundle_executable_keeps_exe_dir_marker_lookup() {
        let exe_dir = temp_dir("macos-non-bundle");
        std::fs::write(exe_dir.join(PORTABLE_MARKER), b"").expect("write marker");
        assert_eq!(
            resolve_app_dir_for(&Some(PathBuf::from("/fallback/app")), Some(&exe_dir), true),
            Some(exe_dir.clone())
        );
        let _ = std::fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn macos_edge_layouts_do_not_map_to_bundle_parent() {
        let root = temp_dir("macos-non-bundle-layout");
        let exe_dir = root.join("Foo.app").join("Contents").join("Resources");
        std::fs::create_dir_all(&exe_dir).expect("create dirs");
        assert_eq!(macos_bundle_parent(&exe_dir), None);
        assert_eq!(
            macos_bundle_parent(
                root.join("Foo.app")
                    .join("Contents")
                    .join("MacOS")
                    .as_path()
            ),
            Some(root.as_path())
        );
        assert_eq!(
            macos_bundle_parent(root.join(".app").join("Contents").join("MacOS").as_path()),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_platform_dir_is_application_support() {
        assert_eq!(
            macos_app_dir(Path::new("/Users/alice")),
            PathBuf::from("/Users/alice/Library/Application Support/QuackTail")
        );
    }
}
