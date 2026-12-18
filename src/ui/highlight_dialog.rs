// SPDX-License-Identifier: GPL-3.0-only
//! Keyword highlighting rules dialog: list with add/edit/remove/move and a
//! per-rule editor with inline validation (invalid regex blocks saving).

use eframe::egui::{self, Color32, Ui};

use crate::config::{HexColor, KeywordRule};
use crate::highlight::{self, Highlighter};
use crate::ui::UiState;

#[derive(Default)]
pub(crate) struct DialogState {
    editor: Option<EditorState>,
}

struct EditorState {
    /// Index of the rule being edited; `None` while adding a new rule.
    index: Option<usize>,
    rule: KeywordRule,
    text_coloring: bool,
    whole_line: bool,
    alert: bool,
    error: Option<String>,
}

impl EditorState {
    fn new(index: Option<usize>, rule: KeywordRule) -> Self {
        Self {
            index,
            text_coloring: rule.text_coloring_enabled(),
            whole_line: rule.whole_line_enabled(),
            alert: rule.alert_highlight_enabled(),
            rule,
            error: None,
        }
    }

    fn new_rule() -> KeywordRule {
        KeywordRule {
            text_coloring: Some(true),
            whole_line: Some(false),
            alert_highlight: Some(true),
            text_color: Some(HexColor::new([255, 255, 255])),
            background_color: Some(HexColor::new([255, 0, 0])),
            ..KeywordRule::default()
        }
    }

    /// Validates and writes the editor fields into `rules`. On an invalid rule
    /// nothing is modified and the error is shown inline.
    fn save(&mut self, rules: &mut Vec<KeywordRule>) -> bool {
        self.rule.text_coloring = Some(self.text_coloring);
        self.rule.whole_line = Some(self.whole_line);
        self.rule.alert_highlight = Some(self.alert);
        if !self.text_coloring {
            self.rule.text_color = None;
            self.rule.background_color = None;
        }
        if let Err(error) = highlight::validate_rule(&self.rule) {
            self.error = Some(error);
            return false;
        }
        self.error = None;
        match self.index {
            Some(index) if index < rules.len() => rules[index] = self.rule.clone(),
            _ => rules.push(self.rule.clone()),
        }
        true
    }
}

pub(crate) fn window(state: &mut UiState, ctx: &egui::Context) {
    let mut open = state.show_highlight_editor;
    let mut changed = false;

    let active = state.active;
    if let Some(index) = active {
        if let Some(tab) = state.tabs.get_mut(index) {
            let rules = &mut tab.config.keywords;
            let dialog = &mut state.highlight_dialog;
            egui::Window::new("Highlighting rules")
                .open(&mut open)
                .default_width(760.0)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.label(
                        "Rules are checked top to bottom; the first matching colouring rule wins. \
                         Counter and alert flags are collected from every matching rule.",
                    );
                    ui.separator();

                    if let Some(editor) = dialog.editor.as_mut() {
                        editor_ui(ui, editor, rules, &mut changed);
                        if dialog.editor.is_some() && changed {
                            dialog.editor = None;
                        }
                        return;
                    }

                    ui.horizontal(|ui| {
                        if ui.button("Add rule").clicked() {
                            dialog.editor = Some(EditorState::new(None, EditorState::new_rule()));
                        }
                    });
                    ui.separator();

                    if rules.is_empty() {
                        ui.label("No rules. Click Add rule to create one.");
                        return;
                    }

                    let mut edit = None;
                    let mut remove = None;
                    let mut move_up = None;
                    let mut move_down = None;
                    let count = rules.len();
                    for (rule_index, rule) in rules.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}.", rule_index + 1));
                            color_chip(ui, rule.background_color.map(HexColor::rgb));
                            color_chip(ui, rule.text_color.map(HexColor::rgb));
                            ui.label(&rule.keyword);
                            let mut flags: Vec<&str> = Vec::new();
                            flags.push(if rule.match_regular_expression {
                                "regex"
                            } else {
                                "text"
                            });
                            if rule.match_case_sensitive {
                                flags.push("Aa");
                            }
                            if rule.text_coloring_enabled() {
                                flags.push(if rule.whole_line_enabled() {
                                    "whole line"
                                } else {
                                    "keyword"
                                });
                            }
                            if rule.alert_highlight_enabled() {
                                flags.push("alert");
                            }
                            if rule.log_hit_counter {
                                flags.push("hits");
                            }
                            ui.weak(flags.join(", "));
                            if ui.small_button("Edit").clicked() {
                                edit = Some(rule_index);
                            }
                            if ui
                                .add_enabled(rule_index > 0, egui::Button::new("Up").small())
                                .on_hover_text("Move up (higher priority)")
                                .clicked()
                            {
                                move_up = Some(rule_index);
                            }
                            if ui
                                .add_enabled(
                                    rule_index + 1 < count,
                                    egui::Button::new("Down").small(),
                                )
                                .on_hover_text("Move down (lower priority)")
                                .clicked()
                            {
                                move_down = Some(rule_index);
                            }
                            if ui.small_button("Remove").clicked() {
                                remove = Some(rule_index);
                            }
                        });
                    }

                    if let Some(rule_index) = edit {
                        dialog.editor = Some(EditorState::new(
                            Some(rule_index),
                            rules[rule_index].clone(),
                        ));
                    }
                    if let Some(rule_index) = move_up {
                        if rule_index > 0 {
                            rules.swap(rule_index, rule_index - 1);
                            changed = true;
                        }
                    }
                    if let Some(rule_index) = move_down {
                        if rule_index + 1 < rules.len() {
                            rules.swap(rule_index, rule_index + 1);
                            changed = true;
                        }
                    }
                    if let Some(rule_index) = remove {
                        if rule_index < rules.len() {
                            rules.remove(rule_index);
                            changed = true;
                        }
                    }
                });
        }
    } else {
        egui::Window::new("Highlighting rules")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Open a log file to edit its highlighting rules.");
            });
    }

    if let Some(index) = active {
        if changed {
            if let Some(tab) = state.tabs.get_mut(index) {
                tab.highlighter = Highlighter::new(&tab.config.keywords);
                tab.view.row_cache.clear();
                ctx.request_repaint();
            }
        }
    }
    if !open {
        state.highlight_dialog.editor = None;
    }
    state.show_highlight_editor = open;
}

fn editor_ui(
    ui: &mut Ui,
    editor: &mut EditorState,
    rules: &mut Vec<KeywordRule>,
    changed: &mut bool,
) {
    ui.heading(if editor.index.is_some() {
        "Edit rule"
    } else {
        "Add rule"
    });
    ui.horizontal(|ui| {
        ui.label("Keyword:");
        ui.add(
            egui::TextEdit::singleline(&mut editor.rule.keyword)
                .desired_width(320.0)
                .hint_text("Text or regular expression"),
        );
    });
    ui.horizontal(|ui| {
        ui.checkbox(
            &mut editor.rule.match_regular_expression,
            "Regular expression",
        );
        ui.checkbox(&mut editor.rule.match_case_sensitive, "Match case");
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.checkbox(&mut editor.text_coloring, "Line coloring");
        ui.add_enabled(
            editor.text_coloring,
            egui::Checkbox::new(&mut editor.whole_line, "Whole line"),
        )
        .on_hover_text("Colour the whole line instead of just the keyword matches");
    });
    ui.add_enabled_ui(editor.text_coloring, |ui| {
        color_option_ui(
            ui,
            "Text colour",
            &mut editor.rule.text_color,
            [255, 255, 255],
        );
        color_option_ui(
            ui,
            "Background colour",
            &mut editor.rule.background_color,
            [255, 0, 0],
        );
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.checkbox(&mut editor.alert, "Alert highlight");
        ui.checkbox(&mut editor.rule.log_hit_counter, "Window title counter");
    });
    if let Some(error) = &editor.error {
        let color = ui.visuals().error_fg_color;
        ui.colored_label(color, error);
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Save").clicked() && editor.save(rules) {
            *changed = true;
        }
        if ui.button("Cancel").clicked() {
            editor.error = None;
            *changed = true;
        }
    });
}

fn color_option_ui(ui: &mut Ui, label: &str, color: &mut Option<HexColor>, default: [u8; 3]) {
    ui.horizontal(|ui| {
        let mut enabled = color.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *color = if enabled {
                Some(HexColor::new(default))
            } else {
                None
            };
        }
        if let Some(hex) = color.as_mut() {
            let mut rgb = hex.rgb();
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *hex = HexColor::new(rgb);
            }
        }
    });
}

fn color_chip(ui: &mut Ui, rgb: Option<[u8; 3]>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    if let Some(rgb) = rgb {
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    } else {
        let stroke = egui::Stroke::new(1.0, ui.visuals().weak_text_color());
        ui.painter()
            .rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::{ERROR_RGB, WARN_RGB};

    fn sample_rule(keyword: &str) -> KeywordRule {
        KeywordRule {
            keyword: keyword.to_string(),
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new(ERROR_RGB)),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        }
    }

    #[test]
    fn add_rule_appends_and_writes_flags() {
        let mut rules = vec![sample_rule("first")];
        let mut editor = EditorState::new(None, EditorState::new_rule());
        editor.rule.keyword = "second".into();
        editor.alert = false;
        editor.whole_line = true;
        assert!(editor.save(&mut rules));
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[1].keyword, "second");
        assert_eq!(rules[1].whole_line, Some(true));
        assert_eq!(rules[1].alert_highlight, Some(false));
        assert_eq!(rules[1].text_coloring, Some(true));
    }

    #[test]
    fn edit_rule_replaces_in_place() {
        let mut rules = vec![sample_rule("first"), sample_rule("second")];
        let mut editor = EditorState::new(Some(0), rules[0].clone());
        editor.rule.keyword = "renamed".into();
        assert!(editor.save(&mut rules));
        assert_eq!(rules[0].keyword, "renamed");
        assert_eq!(rules[1].keyword, "second");
    }

    #[test]
    fn invalid_regex_blocks_save_and_reports_error() {
        let mut rules = vec![sample_rule("first")];
        let mut editor = EditorState::new(None, EditorState::new_rule());
        editor.rule.keyword = "([unclosed".into();
        editor.rule.match_regular_expression = true;
        assert!(!editor.save(&mut rules));
        assert_eq!(rules.len(), 1);
        assert!(editor
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Invalid regex"));
    }

    #[test]
    fn empty_keyword_blocks_save() {
        let mut rules = Vec::new();
        let mut editor = EditorState::new(None, EditorState::new_rule());
        assert!(!editor.save(&mut rules));
        assert!(rules.is_empty());
        assert!(editor.error.is_some());
    }

    #[test]
    fn disabling_text_coloring_clears_colors() {
        let mut rules = Vec::new();
        let mut editor = EditorState::new(None, EditorState::new_rule());
        editor.rule.keyword = "quiet".into();
        editor.text_coloring = false;
        assert!(editor.save(&mut rules));
        assert_eq!(rules[0].text_color, None);
        assert_eq!(rules[0].background_color, None);
        assert_eq!(rules[0].text_coloring, Some(false));
    }

    #[test]
    fn new_rule_defaults_match_csharp_dialog() {
        let rule = EditorState::new_rule();
        assert_eq!(rule.text_coloring, Some(true));
        assert_eq!(rule.whole_line, Some(false));
        assert_eq!(rule.alert_highlight, Some(true));
        assert_eq!(rule.text_color, Some(HexColor::new([255, 255, 255])));
        assert_eq!(rule.background_color, Some(HexColor::new([255, 0, 0])));
        assert_eq!(WARN_RGB, [255, 179, 0]);
    }
}
