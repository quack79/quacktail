// SPDX-License-Identifier: GPL-3.0-only
//! Per-tab View Options dialog, Apply to All groups and Save as Default.

use std::path::Path;

use eframe::egui::{self, FontFamily, Ui};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::config::{HexColor, ViewConfig, DEFAULT_FONT_SIZE};
use crate::highlight::Highlighter;
use crate::ui::UiState;

pub(crate) const VIEW_OPTIONS: ActionId = ActionId("view.options");

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: VIEW_OPTIONS,
        label: "View Options...",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: open_active,
        menu: Some(MenuPlacement::new(Menu::View, 35)),
    });
}

/// Which option groups Apply to All copies to the other open tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ApplyGroups {
    pub colors: bool,
    pub font: bool,
    pub keywords: bool,
}

#[derive(Default)]
pub(crate) struct ViewOptionsState {
    pub(crate) open: bool,
    tab_id: Option<u64>,
    draft: Option<ViewConfig>,
    draft_title: String,
    apply_all_open: bool,
    apply_colors: bool,
    apply_font: bool,
    apply_keywords: bool,
    message: Option<String>,
}

fn open_active(state: &mut UiState) {
    let Some(tab) = state.active_tab() else {
        return;
    };
    let tab_id = tab.id;
    let config = tab.config.clone();
    let title = config.title.clone().unwrap_or_default();
    state.view_options.open = true;
    state.view_options.tab_id = Some(tab_id);
    state.view_options.draft = Some(config);
    state.view_options.draft_title = title;
    state.view_options.message = None;
    state.view_options.apply_all_open = false;
}

/// Effective font family for rendering a view's config.
pub fn display_font_family(family: Option<&str>) -> FontFamily {
    match family {
        Some(name) if name.eq_ignore_ascii_case("proportional") => FontFamily::Proportional,
        _ => FontFamily::Monospace,
    }
}

/// Effective font size for rendering a view's config (clamped to a sane range).
pub fn display_font_size(size: f32) -> f32 {
    if size.is_finite() {
        size.clamp(6.0, 48.0)
    } else {
        DEFAULT_FONT_SIZE
    }
}

fn font_family_label(family: Option<&str>) -> &'static str {
    match family {
        Some(name) if name.eq_ignore_ascii_case("proportional") => "Proportional",
        _ => "Monospace",
    }
}

/// Builds the final per-view config from the draft and the title field.
pub(crate) fn finalized_config(draft: &ViewConfig, title: &str, path: &Path) -> ViewConfig {
    let mut config = draft.clone();
    let title = title.trim();
    config.title = if title.is_empty() {
        None
    } else {
        Some(title.to_owned())
    };
    config.path = path.to_path_buf();
    config
}

/// Copies the selected option groups from `source` onto `target`.
pub(crate) fn apply_groups(source: &ViewConfig, target: &mut ViewConfig, groups: ApplyGroups) {
    if groups.colors {
        target.colors = source.colors.clone();
        target.bookmarks = source.bookmarks.clone();
    }
    if groups.font {
        target.font = source.font.clone();
    }
    if groups.keywords {
        target.keywords = source.keywords.clone();
    }
}

fn apply_config_to_tab(state: &mut UiState, tab_id: u64, mut config: ViewConfig) {
    let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
        return;
    };
    config.path = tab.path.clone();
    if tab.config == config {
        return;
    }
    let keywords_changed = tab.config.keywords != config.keywords;
    tab.config = config;
    if keywords_changed {
        tab.highlighter = Highlighter::new(&tab.config.keywords);
    }
    if !tab.config.display_change_marker {
        tab.unread = false;
    }
    tab.view.row_cache.clear();
}

pub(crate) fn apply_to_all_tabs(state: &mut UiState, current_tab_id: u64, groups: ApplyGroups) {
    let Some(source) = state
        .tabs
        .iter()
        .find(|tab| tab.id == current_tab_id)
        .map(|tab| tab.config.clone())
    else {
        return;
    };
    for tab in &mut state.tabs {
        if tab.id == current_tab_id {
            continue;
        }
        let keywords_changed = groups.keywords && tab.config.keywords != source.keywords;
        apply_groups(&source, &mut tab.config, groups);
        if keywords_changed {
            tab.highlighter = Highlighter::new(&tab.config.keywords);
        }
        if !tab.config.display_change_marker {
            tab.unread = false;
        }
        tab.view.row_cache.clear();
    }
}

fn option_color(ui: &mut Ui, label: &str, color: &mut Option<HexColor>, default: [u8; 3]) {
    ui.vertical(|ui| {
        let mut enabled = color.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *color = if enabled {
                Some(HexColor(default))
            } else {
                None
            };
        }
        if let Some(hex) = color.as_mut() {
            ui.color_edit_button_srgb(&mut hex.0);
        }
    });
}

/// Draws the View Options and Apply to All dialogs when open.
pub(crate) fn window(state: &mut UiState, ctx: &egui::Context) {
    if !state.view_options.open && !state.view_options.apply_all_open {
        return;
    }
    let Some(tab_id) = state.view_options.tab_id else {
        state.view_options.open = false;
        state.view_options.apply_all_open = false;
        return;
    };
    let Some((tab_name, tab_path)) = state
        .tabs
        .iter()
        .find(|tab| tab.id == tab_id)
        .map(|tab| (tab.display_name(), tab.path.clone()))
    else {
        state.view_options.open = false;
        state.view_options.apply_all_open = false;
        return;
    };

    let mut close = false;
    let mut apply_to_tab = false;
    let mut open_apply_all = false;
    let mut save_default = false;
    let mut apply_groups_choice: Option<ApplyGroups> = None;
    let mut open_local;

    {
        let view_options = &mut state.view_options;
        open_local = view_options.open;
        let ViewOptionsState {
            draft,
            draft_title,
            message,
            apply_all_open,
            apply_colors,
            apply_font,
            apply_keywords,
            ..
        } = view_options;

        if open_local {
            if let Some(config) = draft.as_mut() {
                let title_window = format!("View Options - {tab_name}");
                egui::Window::new(title_window)
                    .open(&mut open_local)
                    .collapsible(false)
                    .default_width(520.0)
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Title:");
                            ui.add_enabled(
                                !config.title_match_filename,
                                egui::TextEdit::singleline(draft_title)
                                    .desired_width(240.0)
                                    .hint_text("File name"),
                            );
                        });
                        ui.checkbox(&mut config.title_match_filename, "Title match filename");
                        ui.separator();
                        ui.label("View");
                        ui.horizontal(|ui| {
                            option_color(
                                ui,
                                "Text colour",
                                &mut config.colors.text,
                                [220, 220, 220],
                            );
                            option_color(
                                ui,
                                "Background",
                                &mut config.colors.background,
                                [30, 30, 30],
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Font family:");
                            let current = config.font.family.clone();
                            egui::ComboBox::from_id_salt(("view_options_font_family", tab_id))
                                .selected_text(font_family_label(current.as_deref()))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(current.is_none(), "Monospace")
                                        .clicked()
                                    {
                                        config.font.family = None;
                                    }
                                    let proportional = Some("proportional".to_owned());
                                    if ui
                                        .selectable_label(
                                            current.as_deref() == proportional.as_deref(),
                                            "Proportional",
                                        )
                                        .clicked()
                                    {
                                        config.font.family = proportional;
                                    }
                                });
                            ui.label("Size:");
                            ui.add(
                                egui::DragValue::new(&mut config.font.size)
                                    .range(6.0..=48.0)
                                    .speed(0.25)
                                    .suffix(" pt"),
                            );
                        });
                        ui.horizontal(|ui| {
                            option_color(
                                ui,
                                "Bookmark text",
                                &mut config.bookmarks.text,
                                [255, 255, 0],
                            );
                            option_color(
                                ui,
                                "Bookmark background",
                                &mut config.bookmarks.background,
                                [0, 0, 128],
                            );
                        });
                        ui.checkbox(
                            &mut config.display_change_marker,
                            "Show change marker on tab when the file changes",
                        );
                        ui.separator();
                        ui.label("Check intervals");
                        ui.horizontal(|ui| {
                            ui.label("Reopen check interval:");
                            ui.add(
                                egui::DragValue::new(
                                    &mut config.intervals.file_check_interval_secs,
                                )
                                .range(1..=3600)
                                .suffix(" s"),
                            );
                            ui.label("Change check interval:");
                            ui.add(
                                egui::DragValue::new(
                                    &mut config.intervals.file_change_check_interval_ms,
                                )
                                .range(50..=60_000)
                                .suffix(" ms"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Cached lines:");
                            ui.add(
                                egui::DragValue::new(&mut config.intervals.file_cache_size)
                                    .range(100..=100_000),
                            );
                        });
                        if let Some(message) = message.as_ref() {
                            ui.separator();
                            ui.label(message);
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("OK").clicked() {
                                apply_to_tab = true;
                                close = true;
                            }
                            if ui.button("Apply to All...").clicked() {
                                apply_to_tab = true;
                                open_apply_all = true;
                            }
                            if ui.button("Save as Default").clicked() {
                                apply_to_tab = true;
                                save_default = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    });
            }
        }

        if *apply_all_open && open_local {
            let title = "Apply Options to All Views";
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("Copy the current view's options to every other open tab:");
                    ui.checkbox(apply_colors, "View Colors");
                    ui.checkbox(apply_font, "View Font");
                    ui.checkbox(apply_keywords, "Keyword Highlight");
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            apply_groups_choice = Some(ApplyGroups {
                                colors: *apply_colors,
                                font: *apply_font,
                                keywords: *apply_keywords,
                            });
                            *apply_all_open = false;
                        }
                        if ui.button("Cancel").clicked() {
                            *apply_all_open = false;
                        }
                    });
                });
        }
    }

    if !open_local {
        close = true;
    }
    if let Some(groups) = apply_groups_choice {
        let current = state
            .view_options
            .draft
            .as_ref()
            .map(|draft| finalized_config(draft, &state.view_options.draft_title, &tab_path));
        if let Some(config) = current {
            apply_config_to_tab(state, tab_id, config);
            apply_to_all_tabs(state, tab_id, groups);
            state.view_options.message = Some("Applied to all open tabs.".to_owned());
        }
    }
    if apply_to_tab {
        if let Some(draft) = state.view_options.draft.as_ref() {
            let config = finalized_config(draft, &state.view_options.draft_title, &tab_path);
            apply_config_to_tab(state, tab_id, config);
        }
    }
    if save_default {
        if let Some(draft) = state.view_options.draft.as_ref() {
            let config = finalized_config(draft, &state.view_options.draft_title, &tab_path);
            state.settings.defaults = config.to_defaults();
            state.persist_settings();
            state.view_options.message = Some("Saved as default for new tabs.".to_owned());
        }
    }
    if open_apply_all {
        state.view_options.apply_all_open = true;
    }
    if close {
        state.view_options.open = false;
        state.view_options.apply_all_open = false;
        state.view_options.draft = None;
        state.view_options.message = None;
    } else {
        state.view_options.open = true;
    }
}

/// Test helper: build a ViewConfig with a given title and marker flag.
#[cfg(test)]
fn test_config(title: Option<&str>) -> ViewConfig {
    let mut config = ViewConfig::new("log.txt");
    config.title = title.map(str::to_owned);
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BookmarkColors, FontConfig, HexColor, ViewColors, ViewDefaults};

    #[test]
    fn finalized_config_handles_empty_and_trimmed_titles() {
        let mut draft = test_config(Some("Old"));
        draft.title_match_filename = true;
        let config = finalized_config(&draft, "  New title  ", Path::new("/tmp/a.log"));
        assert_eq!(config.title.as_deref(), Some("New title"));
        assert!(config.title_match_filename);
        assert_eq!(config.path, Path::new("/tmp/a.log"));

        let config = finalized_config(&draft, "   ", Path::new("/tmp/a.log"));
        assert_eq!(config.title, None);
    }

    #[test]
    fn apply_groups_copies_only_selected_groups() {
        let mut source = test_config(Some("Source"));
        source.colors = ViewColors {
            text: Some(HexColor([1, 2, 3])),
            background: Some(HexColor([4, 5, 6])),
        };
        source.bookmarks = BookmarkColors {
            text: Some(HexColor([7, 8, 9])),
            background: None,
        };
        source.font = FontConfig {
            size: 19.0,
            family: Some("proportional".into()),
        };
        source.keywords.push(Default::default());

        let mut target = ViewConfig::new("other.log");
        target.font = FontConfig {
            size: 11.0,
            family: None,
        };
        let original_colors = target.colors.clone();

        apply_groups(
            &source,
            &mut target,
            ApplyGroups {
                colors: false,
                font: true,
                keywords: false,
            },
        );
        assert_eq!(target.font, source.font);
        assert_eq!(target.colors, original_colors);
        assert!(target.keywords.is_empty());

        apply_groups(
            &source,
            &mut target,
            ApplyGroups {
                colors: true,
                font: false,
                keywords: true,
            },
        );
        assert_eq!(target.colors, source.colors);
        assert_eq!(target.bookmarks, source.bookmarks);
        assert_eq!(target.keywords, source.keywords);
        assert_eq!(target.font, source.font);
    }

    #[test]
    fn defaults_round_trip_through_view_config() {
        let mut source = test_config(Some("Custom"));
        source.colors.background = Some(HexColor([10, 20, 30]));
        source.font = FontConfig {
            size: 17.0,
            family: Some("proportional".into()),
        };
        source.intervals.file_check_interval_secs = 42;
        source.display_change_marker = false;
        source.title_match_filename = true;
        let defaults: ViewDefaults = source.to_defaults();
        let fresh = ViewConfig::with_defaults("new.log", &defaults);
        assert_eq!(fresh.colors, source.colors);
        assert_eq!(fresh.font, source.font);
        assert_eq!(fresh.intervals, source.intervals);
        assert!(!fresh.display_change_marker);
        assert!(fresh.title_match_filename);
        assert_eq!(fresh.title, None);
    }

    #[test]
    fn font_helpers_clamp_and_pick_family() {
        assert_eq!(display_font_family(None), FontFamily::Monospace);
        assert_eq!(
            display_font_family(Some("proportional")),
            FontFamily::Proportional
        );
        assert_eq!(
            display_font_family(Some("Monospace")),
            FontFamily::Monospace
        );
        assert_eq!(display_font_size(13.0), 13.0);
        assert_eq!(display_font_size(100.0), 48.0);
        assert_eq!(display_font_size(1.0), 6.0);
        assert_eq!(display_font_size(f32::NAN), DEFAULT_FONT_SIZE);
    }
}
