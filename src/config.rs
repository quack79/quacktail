// SPDX-License-Identifier: GPL-3.0-only
//! Persistent settings and per-view/session configuration model.
//!
//! The whole model is serialized as JSON into `quacktail.json` (see
//! [`crate::settings`]). Every field has a default and unknown fields are
//! ignored, so older or newer settings files load without losing known values.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Default view font size in points (matches the prototype's row font).
pub const DEFAULT_FONT_SIZE: f32 = 13.0;
/// Default number of lines cached per view (C# `DefaultFileCacheSize`).
pub const DEFAULT_FILE_CACHE_SIZE: usize = 1000;
/// Default interval between full file checks, in seconds (C# `DefaultFileCheckIntervalSeconds`).
pub const DEFAULT_FILE_CHECK_INTERVAL_SECS: u32 = 10;
/// Default interval between change checks, in milliseconds (C# `DefaultFileChangeCheckIntervalMs`).
pub const DEFAULT_FILE_CHANGE_CHECK_INTERVAL_MS: u32 = 500;

/// Colour theme selection. `System` follows the operating system's light/dark
/// preference; it is the default when no setting has been saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

/// An RGB colour stored as `#RRGGBB` in the settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct HexColor(pub [u8; 3]);

impl HexColor {
    pub const fn new(rgb: [u8; 3]) -> Self {
        Self(rgb)
    }

    pub const fn rgb(self) -> [u8; 3] {
        self.0
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        let hex = value.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if hex.len() != 6 || !hex.is_ascii() {
            return Err(format!("invalid colour {value:?}: expected #RRGGBB"));
        }
        let parse_pair = |range: std::ops::Range<usize>| {
            u8::from_str_radix(&hex[range], 16)
                .map_err(|_| format!("invalid colour {value:?}: expected #RRGGBB"))
        };
        Ok(Self([
            parse_pair(0..2)?,
            parse_pair(2..4)?,
            parse_pair(4..6)?,
        ]))
    }
}

impl std::fmt::Display for HexColor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.0[0], self.0[1], self.0[2])
    }
}

impl std::str::FromStr for HexColor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl From<HexColor> for String {
    fn from(color: HexColor) -> Self {
        color.to_string()
    }
}

impl TryFrom<String> for HexColor {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

/// Foreground/background colours for the text area of a view.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewColors {
    pub text: Option<HexColor>,
    pub background: Option<HexColor>,
}

/// Foreground/background colours for bookmarked lines in a view.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookmarkColors {
    pub text: Option<HexColor>,
    pub background: Option<HexColor>,
}

/// Font selection for a view's text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub size: f32,
    /// Optional monospace family name; `None` uses the built-in font.
    pub family: Option<String>,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            size: DEFAULT_FONT_SIZE,
            family: None,
        }
    }
}

/// Polling/caching intervals for a view (C# `TailFileConfig` defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewIntervals {
    pub file_check_interval_secs: u32,
    pub file_change_check_interval_ms: u32,
    pub file_cache_size: usize,
}

impl Default for ViewIntervals {
    fn default() -> Self {
        Self {
            file_check_interval_secs: DEFAULT_FILE_CHECK_INTERVAL_SECS,
            file_change_check_interval_ms: DEFAULT_FILE_CHANGE_CHECK_INTERVAL_MS,
            file_cache_size: DEFAULT_FILE_CACHE_SIZE,
        }
    }
}

/// External tool launched from a keyword rule (C# `ExternalToolConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalToolConfig {
    pub name: String,
    pub command: String,
    pub arguments: String,
    pub initial_directory: String,
    pub shortcut_key: String,
    pub run_as_admin: bool,
    pub hide_window: bool,
}

/// Keyword highlight/filter/counter rule, saved per view (C# `TailKeywordConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeywordRule {
    pub keyword: String,
    pub match_case_sensitive: bool,
    pub match_regular_expression: bool,
    pub log_hit_counter: bool,
    pub external_tool: Option<ExternalToolConfig>,
    /// `None` defaults to `!log_hit_counter`, matching the C# model.
    pub text_coloring: Option<bool>,
    /// `Some(true)` colours the whole matching line; `None`/`Some(false)`
    /// colours only the matched keyword spans.
    pub whole_line: Option<bool>,
    /// `None` defaults to `!log_hit_counter`, matching the C# model.
    pub alert_highlight: Option<bool>,
    pub text_color: Option<HexColor>,
    pub background_color: Option<HexColor>,
}

impl KeywordRule {
    /// Whether matching text is coloured; defaults to `!log_hit_counter`.
    pub fn text_coloring_enabled(&self) -> bool {
        self.text_coloring.unwrap_or(!self.log_hit_counter)
    }

    /// Whether matching text is coloured across the whole line; defaults to
    /// keyword-only spans.
    pub fn whole_line_enabled(&self) -> bool {
        self.whole_line.unwrap_or(false)
    }

    /// Whether matches are highlighted as alerts; defaults to `!log_hit_counter`.
    pub fn alert_highlight_enabled(&self) -> bool {
        self.alert_highlight.unwrap_or(!self.log_hit_counter)
    }
}

/// Default options applied to new views ("Save as Default" in the C# UI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewDefaults {
    pub colors: ViewColors,
    pub font: FontConfig,
    pub intervals: ViewIntervals,
    pub keywords: Vec<KeywordRule>,
    pub bookmarks: BookmarkColors,
    pub title_match_filename: bool,
    pub display_change_marker: bool,
}

impl Default for ViewDefaults {
    fn default() -> Self {
        Self {
            colors: ViewColors::default(),
            font: FontConfig::default(),
            intervals: ViewIntervals::default(),
            keywords: crate::highlight::default_rules(),
            bookmarks: BookmarkColors::default(),
            title_match_filename: false,
            display_change_marker: true,
        }
    }
}

/// One tailed file/view and all of its per-view options (C# `TailFileConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewConfig {
    pub path: PathBuf,
    /// Explicit encoding label; `None` auto-detects.
    pub encoding: Option<String>,
    pub title: Option<String>,
    pub title_match_filename: bool,
    pub colors: ViewColors,
    pub font: FontConfig,
    pub intervals: ViewIntervals,
    pub keywords: Vec<KeywordRule>,
    pub bookmarks: BookmarkColors,
    pub display_change_marker: bool,
    /// Quick keyword bar state (C# `TailFileConfig` quick keyword fields).
    pub quick_keyword: String,
    pub quick_highlight: bool,
    pub quick_highlight_color: Option<HexColor>,
    pub quick_filter: bool,
    pub quick_inverse: bool,
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            encoding: None,
            title: None,
            title_match_filename: false,
            colors: ViewColors::default(),
            font: FontConfig::default(),
            intervals: ViewIntervals::default(),
            keywords: Vec::new(),
            bookmarks: BookmarkColors::default(),
            display_change_marker: true,
            quick_keyword: String::new(),
            quick_highlight: false,
            quick_highlight_color: None,
            quick_filter: false,
            quick_inverse: false,
        }
    }
}

impl ViewConfig {
    /// A view with default options for `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }

    /// A view for `path` using the saved default options.
    pub fn with_defaults(path: impl Into<PathBuf>, defaults: &ViewDefaults) -> Self {
        Self {
            path: path.into(),
            encoding: None,
            title: None,
            title_match_filename: defaults.title_match_filename,
            colors: defaults.colors.clone(),
            font: defaults.font.clone(),
            intervals: defaults.intervals,
            keywords: defaults.keywords.clone(),
            bookmarks: defaults.bookmarks.clone(),
            display_change_marker: defaults.display_change_marker,
            quick_keyword: String::new(),
            quick_highlight: false,
            quick_highlight_color: None,
            quick_filter: false,
            quick_inverse: false,
        }
    }

    /// The view's options without its per-view path, encoding and title.
    pub fn to_defaults(&self) -> ViewDefaults {
        ViewDefaults {
            colors: self.colors.clone(),
            font: self.font.clone(),
            intervals: self.intervals,
            keywords: self.keywords.clone(),
            bookmarks: self.bookmarks.clone(),
            title_match_filename: self.title_match_filename,
            display_change_marker: self.display_change_marker,
        }
    }

    /// Quick highlight colour as RGB, defaulting to yellow (C# default).
    pub fn quick_highlight_rgb(&self) -> [u8; 3] {
        self.quick_highlight_color
            .map(HexColor::rgb)
            .unwrap_or([255, 255, 0])
    }
}

/// Tab/window layout (C# `MdiLayoutMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    #[default]
    None,
    Cascade,
    TileHorizontal,
    TileVertical,
}

/// Restorable session: open views, active tab, layout and always-on-top.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    pub views: Vec<ViewConfig>,
    pub selected_tab: usize,
    pub layout: LayoutMode,
    pub always_on_top: bool,
}

/// Persisted main window position and size. `None` fields mean "let the OS place it".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub maximized: bool,
}

/// Top-level application settings persisted in `quacktail.json`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub window: WindowState,
    pub always_on_top: bool,
    pub recent_files: Vec<PathBuf>,
    pub last_session: Option<SessionConfig>,
    pub defaults: ViewDefaults,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_parses_and_formats() {
        let color = HexColor::parse("#ff00Aa").unwrap();
        assert_eq!(color.rgb(), [0xff, 0x00, 0xaa]);
        assert_eq!(color.to_string(), "#FF00AA");
        assert_eq!("00ff00".parse::<HexColor>().unwrap(), HexColor([0, 255, 0]));
        assert!(HexColor::parse("red").is_err());
        assert!(HexColor::parse("#12345").is_err());
        assert!(HexColor::parse("#12345G").is_err());
    }

    #[test]
    fn keyword_rule_defaults_match_csharp() {
        let rule = KeywordRule {
            keyword: "ERROR".into(),
            ..KeywordRule::default()
        };
        assert!(rule.text_coloring_enabled());
        assert!(rule.alert_highlight_enabled());

        let counter = KeywordRule {
            keyword: "ERROR".into(),
            log_hit_counter: true,
            ..KeywordRule::default()
        };
        assert!(!counter.text_coloring_enabled());
        assert!(!counter.alert_highlight_enabled());

        let explicit = KeywordRule {
            log_hit_counter: true,
            alert_highlight: Some(true),
            ..KeywordRule::default()
        };
        assert!(explicit.alert_highlight_enabled());
        assert!(!explicit.text_coloring_enabled());
    }
}
