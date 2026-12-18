// SPDX-License-Identifier: GPL-3.0-only
//! Log view: virtualised rows, scroll/follow state, row galley cache,
//! highlighting rule editor, and theme actions.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, FontId, Galley, Key, Modifiers, RichText, Sense, Ui, Vec2,
};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement, Shortcut};
use crate::highlight::{self, HighlightRule, Highlighter};
use crate::ui::tabs::Tab;
use crate::ui::{Theme, UiState};

pub(crate) const ROW_HEIGHT: f32 = 18.0;
const FONT_SIZE: f32 = 13.0;
/// Slack used when comparing the scroll position with the end of the content.
const BOTTOM_TOLERANCE: f32 = 4.0;
/// Cached row galleys are rebuilt after this many rendered frames as an atlas
/// safety net.
const ROW_CACHE_MAX_AGE: u64 = 120;

pub(crate) const SET_DARK: ActionId = ActionId("view.theme_dark");
pub(crate) const SET_LIGHT: ActionId = ActionId("view.theme_light");
pub(crate) const TOGGLE_THEME: ActionId = ActionId("view.toggle_theme");
pub(crate) const TOGGLE_FOLLOW: ActionId = ActionId("view.toggle_follow");
pub(crate) const OPEN_HIGHLIGHT_EDITOR: ActionId = ActionId("view.highlighting");

fn set_dark(state: &mut UiState) {
    state.set_theme(Theme::Dark);
}

fn set_light(state: &mut UiState) {
    state.set_theme(Theme::Light);
}

fn toggle_theme(state: &mut UiState) {
    let theme = state.theme.toggled();
    state.set_theme(theme);
    state.ctx.request_repaint();
}

fn toggle_follow(state: &mut UiState) {
    if let Some(tab) = state.active_tab_mut() {
        tab.view.follow = !tab.view.follow;
        tab.view.auto_resume = tab.view.follow;
        if tab.view.follow {
            tab.view.pending_scroll = Some(PendingScroll::Bottom);
        }
    }
}

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: SET_DARK,
        label: "Dark",
        shortcut: None,
        enabled: |_| true,
        run: set_dark,
        menu: Some(MenuPlacement::new(Menu::View, 10).checked(|state| state.theme == Theme::Dark)),
    });
    registry.register(Action {
        id: SET_LIGHT,
        label: "Light",
        shortcut: None,
        enabled: |_| true,
        run: set_light,
        menu: Some(MenuPlacement::new(Menu::View, 20).checked(|state| state.theme == Theme::Light)),
    });
    registry.register(Action {
        id: TOGGLE_THEME,
        label: "Toggle theme",
        shortcut: Some(Shortcut::new(Modifiers::COMMAND, Key::T)),
        enabled: |_| true,
        run: toggle_theme,
        menu: None,
    });
    registry.register(Action {
        id: TOGGLE_FOLLOW,
        label: "Follow",
        shortcut: None,
        enabled: |state| state.active.is_some(),
        run: toggle_follow,
        menu: None,
    });
    registry.register(Action {
        id: OPEN_HIGHLIGHT_EDITOR,
        label: "Highlighting...",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.show_highlight_editor = true,
        menu: Some(MenuPlacement::new(Menu::View, 30).separator_before()),
    });
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PendingScroll {
    Bottom,
    Line { index: usize, fraction: f32 },
}

/// Per-tab log view state.
pub(crate) struct ViewState {
    pub(crate) follow: bool,
    /// False after the user explicitly turned Follow off; prevents scroll-to-bottom
    /// from silently turning it back on.
    pub(crate) auto_resume: bool,
    pub(crate) highlight_row: Option<usize>,
    pub(crate) pending_scroll: Option<PendingScroll>,
    pub(crate) last_offset_y: f32,
    pub(crate) row_cache: RowCache,
}

impl ViewState {
    pub(crate) fn new() -> Self {
        Self {
            follow: true,
            auto_resume: true,
            highlight_row: None,
            pending_scroll: Some(PendingScroll::Bottom),
            last_offset_y: 0.0,
            row_cache: RowCache::default(),
        }
    }
}

#[derive(PartialEq)]
struct RowMeta {
    pixels_per_point: f32,
    font_image_size: [usize; 2],
    max_chars: usize,
    show_line_numbers: bool,
    default_text_color: Color32,
    gutter_color: Color32,
}

struct CachedRow {
    line: String,
    /// Line number (gutter colour) and truncated log text in one laid-out galley.
    galley: Arc<Galley>,
}

#[derive(Default)]
pub(crate) struct RowCache {
    meta: Option<RowMeta>,
    rows: HashMap<usize, CachedRow>,
    last_frame: Option<u64>,
    /// Galley laid out every frame to notice egui rebuilding its font atlas/cache.
    font_canary: Option<Arc<Galley>>,
}

impl RowCache {
    pub(crate) fn clear(&mut self) {
        self.rows.clear();
        self.meta = None;
        self.last_frame = None;
        self.font_canary = None;
    }

    fn prepare(
        &mut self,
        meta: RowMeta,
        visible: std::ops::Range<usize>,
        frame: u64,
        font_canary: &Arc<Galley>,
    ) {
        let stale = self
            .last_frame
            .is_none_or(|last| frame.wrapping_sub(last) > ROW_CACHE_MAX_AGE);
        // Cached galleys point into egui's font atlas; if egui recreated its font
        // state (new atlas/options), the canary galley is a fresh allocation.
        let fonts_rebuilt = self
            .font_canary
            .as_ref()
            .is_none_or(|previous| !Arc::ptr_eq(previous, font_canary));
        if stale || fonts_rebuilt || self.meta.as_ref() != Some(&meta) {
            self.rows.clear();
        }
        self.meta = Some(meta);
        self.last_frame = Some(frame);
        self.font_canary = Some(Arc::clone(font_canary));
        self.rows.retain(|row, _| visible.contains(row));
    }
}

/// Jumps the view to `line_index` (0-based), following when it is the last line.
pub(crate) fn jump_to_line(tab: &mut Tab, line_index: usize, line_count: usize) {
    tab.view.highlight_row = Some(line_index);
    let is_last = line_index + 1 >= line_count;
    tab.view.follow = is_last;
    tab.view.auto_resume = true;
    tab.view.pending_scroll = Some(if is_last {
        PendingScroll::Bottom
    } else {
        PendingScroll::Line {
            index: line_index,
            fraction: 1.0 / 3.0,
        }
    });
}

pub(crate) fn central_ui(ui: &mut Ui, state: &mut UiState) {
    if state.tabs.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("File > Open... (Ctrl+O) to open a log file").size(16.0));
        });
        return;
    }

    let Some(index) = state.active else {
        return;
    };
    let frame = state.frame;
    let Some(tab) = state.tabs.get_mut(index) else {
        return;
    };
    let highlighter = &state.highlighter;

    let Tab { id, log, view, .. } = tab;
    let ViewState {
        follow,
        auto_resume,
        highlight_row,
        pending_scroll,
        last_offset_y,
        row_cache,
    } = view;

    let line_count = log.line_count();
    let show_line_numbers = !log.is_indexing();
    let hit_row = highlight_row.filter(|&row| row < line_count);
    let following = *follow;

    // Use the current frame's available height, so panel changes (find bar, goto
    // bar, error banner, window resize) do not look like the user scrolled up.
    let viewport_h = ui.available_height().max(ROW_HEIGHT);
    let total_height = line_count as f32 * ROW_HEIGHT;
    let bottom_offset = (total_height - viewport_h).max(0.0);
    let user_scrolled_up = ui.input(|input| input.smooth_scroll_delta.y < 0.0);

    let pending = pending_scroll.take();
    let programmatic_scroll = pending.is_some();
    let forced_offset = if let Some(pending) = pending {
        match pending {
            PendingScroll::Bottom => Some(bottom_offset),
            PendingScroll::Line { index, fraction } => {
                if line_count == 0 {
                    Some(0.0)
                } else {
                    let index = index.min(line_count - 1);
                    Some((index as f32 * ROW_HEIGHT - viewport_h * fraction).max(0.0))
                }
            }
        }
    } else if following {
        Some(bottom_offset)
    } else {
        None
    };

    let font_id = FontId::monospace(FONT_SIZE);
    let char_width = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(&font_id, '0'));
    let char_width = if char_width > 0.5 { char_width } else { 7.5 };
    let digits = line_count.max(1).to_string().len();
    let gutter_width = (digits as f32 * char_width + 16.0).max(44.0);
    // Width of the number + one space prefix when numbers are drawn in the
    // same monospace galley as the line text.
    let number_prefix_width = if show_line_numbers {
        (digits + 1) as f32 * char_width
    } else {
        0.0
    };

    let dark_mode = ui.visuals().dark_mode;
    let default_text_color = ui.visuals().text_color();
    let gutter_color = ui.visuals().weak_text_color();
    let hit_background = hit_row_color(dark_mode);
    // Layout one known glyph per frame; egui's galley cache returns the same
    // allocation until it rebuilds its fonts, which invalidates cached rows.
    let font_canary = ui.ctx().fonts_mut(|fonts| {
        fonts.layout_no_wrap("0".to_owned(), font_id.clone(), default_text_color)
    });

    let scroll_output = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut area = egui::ScrollArea::vertical()
                .id_salt(("quacktail_log_scroll", *id))
                .auto_shrink([false, false]);
            if let Some(offset) = forced_offset {
                area = area.vertical_scroll_offset(offset);
            }
            area.show_rows(ui, ROW_HEIGHT, line_count, |ui, row_range| {
                let lines = log.lines(row_range.start, row_range.len());
                let content_width = ui.available_width();
                let text_width = (content_width - gutter_width).max(0.0);
                let max_chars = (text_width / char_width).floor() as usize;
                let meta = RowMeta {
                    pixels_per_point: ui.ctx().pixels_per_point(),
                    font_image_size: ui.ctx().fonts(|fonts| fonts.font_image_size()),
                    max_chars,
                    show_line_numbers,
                    default_text_color,
                    gutter_color,
                };
                row_cache.prepare(meta, row_range.clone(), frame, &font_canary);

                for (offset, line) in lines.into_iter().enumerate() {
                    let row = row_range.start + offset;
                    let (rect, response) = ui
                        .allocate_exact_size(Vec2::new(content_width, ROW_HEIGHT), Sense::hover());
                    let cache_hit = row_cache
                        .rows
                        .get(&row)
                        .is_some_and(|cached| cached.line == line);
                    if !cache_hit {
                        let color = highlighter
                            .color_for(&line)
                            .map_or(default_text_color, |rgb| {
                                Color32::from_rgb(rgb[0], rgb[1], rgb[2])
                            });
                        let mut job = egui::text::LayoutJob::default();
                        if show_line_numbers {
                            let number = format!("{:>width$} ", row + 1, width = digits);
                            job.append(
                                &number,
                                0.0,
                                egui::TextFormat {
                                    font_id: font_id.clone(),
                                    color: gutter_color,
                                    ..Default::default()
                                },
                            );
                        }
                        let shown = truncate_to_chars(&line, max_chars);
                        job.append(
                            shown,
                            0.0,
                            egui::TextFormat {
                                font_id: font_id.clone(),
                                color,
                                ..Default::default()
                            },
                        );
                        let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
                        row_cache.rows.insert(row, CachedRow { line, galley });
                    }
                    let cached = row_cache
                        .rows
                        .get(&row)
                        .expect("row cache entry was inserted above");
                    // Only rows laid out by show_rows (the visible window) get an
                    // AccessKit node: the full 10M-row log is never exposed.
                    response.widget_info(|| {
                        let label = if show_line_numbers {
                            format!(
                                "Line {}: {}",
                                crate::ui::format_thousands(row + 1),
                                cached.line
                            )
                        } else {
                            cached.line.clone()
                        };
                        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label)
                    });
                    if hit_row == Some(row) {
                        ui.painter().rect_filled(rect, 0.0, hit_background);
                    }

                    let row_painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    let text_x = if show_line_numbers {
                        rect.left() + gutter_width - number_prefix_width
                    } else {
                        rect.left() + gutter_width
                    };
                    let position = egui::pos2(text_x, rect.center().y);
                    let aligned = Align2::LEFT_CENTER.anchor_size(position, cached.galley.size());
                    row_painter.galley(aligned.min, Arc::clone(&cached.galley), default_text_color);
                }
            })
        })
        .inner;

    if line_count == 0 {
        ui.painter().text(
            scroll_output.inner_rect.center(),
            Align2::CENTER_CENTER,
            "Empty file",
            font_id,
            gutter_color,
        );
    }

    let offset_y = scroll_output.state.offset.y;
    let max_offset = (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
    // Scale the tolerance with the content height: at 10M rows the scroll offset is
    // ~180M px, where one f32 step is 16 px, so a fixed 4 px tolerance would never
    // count as "at bottom".
    let tolerance = BOTTOM_TOLERANCE.max(max_offset * 1.5e-7);
    let at_bottom = offset_y >= max_offset - tolerance;

    if following {
        // Pause only on a real upward scroll (wheel/trackpad input or a scrollbar
        // drag), not on layout changes such as the find bar opening.
        if !at_bottom && (user_scrolled_up || offset_y < bottom_offset - tolerance) {
            *follow = false;
        }
    } else if !programmatic_scroll && *auto_resume && at_bottom && offset_y > *last_offset_y + 0.5 {
        *follow = true;
    }
    *last_offset_y = offset_y;
}

pub(crate) fn highlight_window(state: &mut UiState, ctx: &egui::Context) {
    let mut open = state.show_highlight_editor;
    let mut changed = false;
    let mut remove_index = None;
    let mut move_up = None;
    let mut move_down = None;
    let mut add_rule = false;
    let mut reset_rules = false;

    {
        let rules = &mut state.rules;
        let rule_errors = &state.rule_errors;

        egui::Window::new("Highlighting rules")
            .open(&mut open)
            .default_width(840.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Add rule").clicked() {
                        add_rule = true;
                    }
                    if ui.button("Reset defaults").clicked() {
                        reset_rules = true;
                    }
                    ui.label(
                        "Checked top to bottom; first matching rule wins (a rule without a \
                         colour stops later rules). New rules are added at the top.",
                    );
                });
                ui.separator();

                if rules.is_empty() {
                    ui.label("No rules. Click Add rule to create one.");
                }

                let rule_count = rules.len();
                for (index, rule) in rules.iter_mut().enumerate() {
                    let mut row_changed = false;
                    ui.horizontal(|ui| {
                        row_changed |= ui
                            .checkbox(&mut rule.enabled, "")
                            .on_hover_text("Enable this rule")
                            .changed();
                        row_changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut rule.pattern)
                                    .desired_width(220.0)
                                    .hint_text("Text or regex pattern"),
                            )
                            .changed();
                        if ui.selectable_label(!rule.is_regex, "Text").clicked() {
                            rule.is_regex = false;
                            row_changed = true;
                        }
                        if ui.selectable_label(rule.is_regex, "Regex").clicked() {
                            rule.is_regex = true;
                            row_changed = true;
                        }
                        row_changed |= ui
                            .checkbox(&mut rule.case_sensitive, "Aa")
                            .on_hover_text("Case sensitive")
                            .changed();
                        let mut has_color = rule.color.is_some();
                        if ui
                            .checkbox(&mut has_color, "Colour")
                            .on_hover_text("Unchecked = normal text colour")
                            .changed()
                        {
                            rule.color = if has_color {
                                Some(highlight::WARN_RGB)
                            } else {
                                None
                            };
                            row_changed = true;
                        }
                        if let Some(rgb) = rule.color.as_mut() {
                            row_changed |= ui.color_edit_button_srgb(rgb).changed();
                        }
                        if ui
                            .add_enabled(index > 0, egui::Button::new("Up").small())
                            .on_hover_text("Move up (higher priority)")
                            .clicked()
                        {
                            move_up = Some(index);
                        }
                        if ui
                            .add_enabled(index + 1 < rule_count, egui::Button::new("Down").small())
                            .on_hover_text("Move down (lower priority)")
                            .clicked()
                        {
                            move_down = Some(index);
                        }
                        if ui.small_button("Remove").clicked() {
                            remove_index = Some(index);
                        }
                    });
                    if let Some(error) = rule_errors.get(index).and_then(|entry| entry.as_deref()) {
                        let color = ui.visuals().error_fg_color;
                        ui.horizontal(|ui| {
                            ui.add_space(22.0);
                            ui.colored_label(color, error);
                        });
                    }
                    if row_changed {
                        changed = true;
                    }
                }
            });
    }

    if add_rule {
        // New rules go first so they are not shadowed by the built-in INFO
        // (normal colour) rule; Up/Down moves them wherever they belong.
        state.rules.insert(
            0,
            HighlightRule {
                pattern: String::new(),
                is_regex: false,
                case_sensitive: false,
                color: Some(highlight::WARN_RGB),
                enabled: true,
            },
        );
        changed = true;
    }
    if let Some(index) = move_up {
        if index > 0 && index < state.rules.len() {
            state.rules.swap(index, index - 1);
            changed = true;
        }
    }
    if let Some(index) = move_down {
        if index + 1 < state.rules.len() {
            state.rules.swap(index, index + 1);
            changed = true;
        }
    }
    if let Some(index) = remove_index {
        if index < state.rules.len() {
            state.rules.remove(index);
            changed = true;
        }
    }
    if reset_rules {
        state.rules = HighlightRule::defaults();
        changed = true;
    }
    state.show_highlight_editor = open;

    if changed {
        state.highlighter = Highlighter::new(&state.rules);
        state.rule_errors = state
            .rules
            .iter()
            .map(|rule| highlight::validate_rule(rule).err())
            .collect();
        for tab in &mut state.tabs {
            tab.view.row_cache.clear();
        }
        ctx.request_repaint();
    }
}

fn truncate_to_chars(line: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    if line.len() <= max_chars {
        return line;
    }
    match line.char_indices().nth(max_chars) {
        Some((byte_index, _)) => &line[..byte_index],
        None => line,
    }
}

fn hit_row_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(44, 68, 102)
    } else {
        Color32::from_rgb(206, 226, 255)
    }
}
