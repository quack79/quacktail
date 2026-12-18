// SPDX-License-Identifier: GPL-3.0-only
//! Settings persistence: atomic JSON writes with corrupt-file fallback.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::{AppSettings, ThemeMode};
use crate::settings::paths;

/// Handle to the JSON settings file.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    /// Store at the platform settings location, or `None` when no config
    /// directory can be determined.
    pub fn platform() -> Option<Self> {
        paths::settings_file().map(Self::at)
    }

    /// Store at an explicit path (used by tests and portable mode).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load settings. A missing file yields defaults; a corrupt file is moved
    /// aside to `<name>.bad` and defaults are used.
    pub fn load(&self) -> AppSettings {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    eprintln!(
                        "warning: could not read settings {}: {err}",
                        self.path.display()
                    );
                }
                return AppSettings::default();
            }
        };

        match serde_json::from_slice::<AppSettings>(&bytes) {
            Ok(settings) => settings,
            Err(err) => {
                let bad = paths::corrupt_path(&self.path);
                match fs::rename(&self.path, &bad) {
                    Ok(()) => eprintln!(
                        "warning: settings {} were corrupt ({err}); moved to {}",
                        self.path.display(),
                        bad.display()
                    ),
                    Err(rename_err) => eprintln!(
                        "warning: settings {} were corrupt ({err}); could not move to {}: {rename_err}",
                        self.path.display(),
                        bad.display()
                    ),
                }
                AppSettings::default()
            }
        }
    }

    /// Write settings atomically: serialize to a sibling temp file, sync it,
    /// then rename it over the destination.
    pub fn save(&self, settings: &AppSettings) -> io::Result<()> {
        let mut data = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
        data.push(b'\n');
        write_atomic(&self.path, &data)
    }

    /// Load just the theme, defaulting to `ThemeMode::System`.
    pub fn load_theme(&self) -> ThemeMode {
        self.load().theme
    }

    /// Persist a new theme choice while keeping the rest of the settings.
    pub fn save_theme(&self, mode: ThemeMode) -> io::Result<()> {
        let mut settings = self.load();
        settings.theme = mode;
        self.save(&settings)
    }
}

/// Creates a fresh exclusive sibling temp file for `path` and returns its path.
fn create_temp(path: &Path) -> io::Result<(File, PathBuf)> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    for _ in 0..32 {
        let attempt = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let mut candidate_name = name.clone();
        candidate_name.push(format!(".{}.{attempt}.tmp", std::process::id()));
        let candidate = match parent {
            Some(parent) => parent.join(&candidate_name),
            None => PathBuf::from(&candidate_name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique temporary file",
    ))
}

/// Writes `data` to a sibling temp file, flushes it and renames it over `path`.
/// The existing destination is left untouched when writing or renaming fails.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    write_atomic_with(path, data, |file, data| {
        file.write_all(data)?;
        file.sync_all()
    })
}

/// Fault-injectable core of [`write_atomic`]: `write` fills the temp file.
fn write_atomic_with(
    path: &Path,
    data: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let (mut file, tmp) = create_temp(path)?;
    let result = (|| -> io::Result<()> {
        let write_result = write(&mut file, data);
        drop(file);
        write_result?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        BookmarkColors, ExternalToolConfig, FontConfig, HexColor, KeywordRule, LayoutMode,
        SessionConfig, ViewColors, ViewConfig, ViewIntervals, WindowState,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quacktail-settings-test-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn file(&self) -> PathBuf {
            self.path.join("quacktail.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_settings() -> AppSettings {
        AppSettings {
            theme: ThemeMode::Dark,
            window: WindowState {
                x: Some(-1200),
                y: Some(40),
                width: Some(1650),
                height: Some(962),
                maximized: true,
            },
            always_on_top: true,
            recent_files: vec![
                PathBuf::from("/var/log/app.log"),
                PathBuf::from(r"C:\logs\service.txt"),
            ],
            last_session: Some(SessionConfig {
                views: vec![ViewConfig {
                    path: PathBuf::from("/var/log/app.log"),
                    encoding: Some("UTF-8".into()),
                    title: Some("App log".into()),
                    title_match_filename: false,
                    colors: ViewColors {
                        text: Some(HexColor([0x12, 0x34, 0x56])),
                        background: Some(HexColor([0xfa, 0xfb, 0xfc])),
                    },
                    font: FontConfig {
                        size: 15.5,
                        family: Some("Menlo".into()),
                    },
                    intervals: ViewIntervals {
                        file_check_interval_secs: 3,
                        file_change_check_interval_ms: 250,
                        file_cache_size: 42,
                    },
                    keywords: vec![KeywordRule {
                        keyword: "(?i)error".into(),
                        match_case_sensitive: false,
                        match_regular_expression: true,
                        log_hit_counter: true,
                        external_tool: Some(ExternalToolConfig {
                            name: "notepad".into(),
                            command: "notepad.exe".into(),
                            arguments: "{file}".into(),
                            initial_directory: r"C:\logs".into(),
                            shortcut_key: "Ctrl+E".into(),
                            run_as_admin: true,
                            hide_window: false,
                        }),
                        text_coloring: Some(true),
                        whole_line: Some(true),
                        alert_highlight: Some(false),
                        text_color: Some(HexColor([0xef, 0x53, 0x50])),
                        background_color: None,
                    }],
                    bookmarks: BookmarkColors {
                        text: Some(HexColor([0xff, 0xff, 0x00])),
                        background: Some(HexColor([0x00, 0x00, 0x80])),
                    },
                    display_change_marker: true,
                    quick_keyword: "timeout".into(),
                    quick_highlight: true,
                    quick_highlight_color: Some(HexColor([0xff, 0xff, 0x00])),
                    quick_filter: true,
                    quick_inverse: false,
                }],
                selected_tab: 0,
                layout: LayoutMode::TileVertical,
                always_on_top: true,
            }),
            defaults: crate::config::ViewDefaults {
                colors: ViewColors {
                    background: Some(HexColor([0x10, 0x20, 0x30])),
                    text: None,
                },
                font: FontConfig {
                    size: 11.0,
                    family: None,
                },
                intervals: ViewIntervals::default(),
                keywords: Vec::new(),
                bookmarks: BookmarkColors::default(),
                title_match_filename: false,
                display_change_marker: true,
            },
        }
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn round_trip_preserves_all_fields() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        let settings = sample_settings();

        store.save(&settings).unwrap();
        assert!(dir.file().exists());
        assert_eq!(dir_entries(&dir.path), vec!["quacktail.json"]);

        let loaded = store.load();
        assert_eq!(loaded, settings);
        // Colours are human-readable hex strings in the file.
        let text = fs::read_to_string(dir.file()).unwrap();
        assert!(text.contains("#123456"));
        assert!(text.contains("tile_vertical"));
    }

    #[test]
    fn save_overwrites_existing_file_atomically() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        let first = AppSettings::default();
        store.save(&first).unwrap();

        let second = AppSettings {
            theme: ThemeMode::Light,
            recent_files: vec![PathBuf::from("first.log")],
            ..AppSettings::default()
        };
        store.save(&second).unwrap();

        assert_eq!(store.load(), second);
        // Only the final file remains: the temp file was renamed, not left behind.
        assert_eq!(dir_entries(&dir.path), vec!["quacktail.json"]);
    }

    #[test]
    fn missing_file_returns_defaults_without_creating_file() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());

        assert_eq!(store.load(), AppSettings::default());
        assert_eq!(store.load().theme, ThemeMode::System);
        assert!(!dir.file().exists());
        assert!(dir_entries(&dir.path).is_empty());
    }

    #[test]
    fn corrupt_file_is_moved_to_bad_and_defaults_used() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        let corrupt = b"{ this is not valid json";
        fs::write(dir.file(), corrupt).unwrap();

        assert_eq!(store.load(), AppSettings::default());
        assert!(!dir.file().exists());
        assert_eq!(
            dir_entries(&dir.path),
            vec!["quacktail.json.bad".to_string()]
        );
        assert_eq!(
            fs::read(dir.path.join("quacktail.json.bad")).unwrap(),
            corrupt
        );

        // A subsequent save starts a fresh valid file alongside the .bad copy.
        store.save(&AppSettings::default()).unwrap();
        assert_eq!(store.load(), AppSettings::default());
        assert_eq!(
            dir_entries(&dir.path),
            vec!["quacktail.json", "quacktail.json.bad"]
        );
    }

    #[test]
    fn invalid_field_value_is_treated_as_corrupt() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        fs::write(dir.file(), r#"{"theme":"neon"}"#).unwrap();

        assert_eq!(store.load(), AppSettings::default());
        assert!(dir.path.join("quacktail.json.bad").exists());
    }

    #[test]
    fn unknown_fields_are_tolerated_and_missing_fields_default() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        let json = r#"{
            "theme": "dark",
            "future_top_level": {"nested": [1, 2, 3]},
            "window": {"maximized": true, "future_window_flag": true},
            "recent_files": ["a.log"],
            "last_session": {
                "selected_tab": 1,
                "always_on_top": true,
                "layout": "cascade",
                "unknown_session_field": "ignored",
                "views": [
                    {
                        "path": "a.log",
                        "encoding": "UTF-8",
                        "unknown_view_field": 7,
                        "font": {"size": 18.0, "unknown_font_field": "x"},
                        "keywords": [
                            {"keyword": "ERROR", "unknown_rule_field": null}
                        ]
                    }
                ]
            }
        }"#;
        fs::write(dir.file(), json).unwrap();

        let loaded = store.load();
        assert!(!dir.path.join("quacktail.json.bad").exists());
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert!(loaded.window.maximized);
        assert_eq!(loaded.window.width, None);
        assert_eq!(loaded.recent_files, vec![PathBuf::from("a.log")]);

        let session = loaded.last_session.unwrap();
        assert_eq!(session.selected_tab, 1);
        assert!(session.always_on_top);
        assert_eq!(session.layout, LayoutMode::Cascade);
        let view = &session.views[0];
        assert_eq!(view.path, PathBuf::from("a.log"));
        assert_eq!(view.encoding.as_deref(), Some("UTF-8"));
        assert_eq!(view.title, None);
        assert_eq!(view.font.size, 18.0);
        assert_eq!(view.font.family, None);
        assert_eq!(view.intervals, ViewIntervals::default());
        assert_eq!(view.keywords.len(), 1);
        assert_eq!(view.keywords[0].keyword, "ERROR");
        assert_eq!(view.colors, ViewColors::default());
    }

    #[test]
    fn theme_helpers_preserve_other_settings() {
        let dir = TempDir::new();
        let store = SettingsStore::at(dir.file());
        assert_eq!(store.load_theme(), ThemeMode::System);

        let mut settings = AppSettings::default();
        settings.recent_files.push(PathBuf::from("keep.log"));
        store.save(&settings).unwrap();

        store.save_theme(ThemeMode::Light).unwrap();
        assert_eq!(store.load_theme(), ThemeMode::Light);
        assert_eq!(store.load().recent_files, vec![PathBuf::from("keep.log")]);
    }

    #[test]
    fn atomic_write_keeps_old_file_on_short_write_and_io_error() {
        let dir = TempDir::new();
        let file = dir.file();
        let old = b"{\"theme\":\"dark\"}\n";
        fs::write(&file, old).unwrap();

        let error = write_atomic_with(&file, b"new settings that never land", |f, data| {
            f.write_all(&data[..4])?;
            Err(io::Error::other("simulated full disk"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(fs::read(&file).unwrap(), old);
        assert_eq!(dir_entries(&dir.path), vec!["quacktail.json"]);

        write_atomic(&file, b"new\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new\n");
        assert_eq!(dir_entries(&dir.path), vec!["quacktail.json"]);
    }

    #[test]
    fn failed_save_leaves_no_temp_file() {
        let dir = TempDir::new();
        // Point the store at an existing directory so the final rename fails.
        let target = dir.path.join("quacktail.json");
        fs::create_dir(&target).unwrap();
        let store = SettingsStore::at(&target);

        assert!(store.save(&AppSettings::default()).is_err());
        assert_eq!(dir_entries(&dir.path), vec!["quacktail.json"]);
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let dir = TempDir::new();
        let nested = dir
            .path
            .join("nested")
            .join("deeper")
            .join("quacktail.json");
        let store = SettingsStore::at(&nested);
        let settings = AppSettings::default();

        store.save(&settings).unwrap();
        assert_eq!(store.load(), settings);
    }
}
