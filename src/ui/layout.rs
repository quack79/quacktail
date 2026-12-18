// SPDX-License-Identifier: GPL-3.0-only
//! Several views at once: tabs plus tiled split panes (Window menu).
//!
//! Layout is saved with sessions (`SessionConfig::layout`). Detached OS
//! windows (egui multi-viewport) were considered and left out of v1.0: every
//! open view stays in the main window as a tab or in a tiled pane.

use eframe::egui::{self, Rect, Ui, UiBuilder};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::config::LayoutMode;
use crate::ui::{view, UiState};

pub(crate) const TABS_MODE: ActionId = ActionId("window.tabs");
pub(crate) const TILE_HORIZONTAL: ActionId = ActionId("window.tile_horizontal");
pub(crate) const TILE_VERTICAL: ActionId = ActionId("window.tile_vertical");
pub(crate) const CLOSE_ALL: ActionId = ActionId("window.close_all");

const PANE_GAP: f32 = 4.0;

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: TABS_MODE,
        label: "Tabs",
        shortcut: None,
        enabled: |_| true,
        run: |state| set_layout(state, LayoutMode::None),
        menu: Some(
            MenuPlacement::new(Menu::Window, 10).checked(|state| state.layout == LayoutMode::None),
        ),
    });
    registry.register(Action {
        id: TILE_HORIZONTAL,
        label: "Tile Horizontally",
        shortcut: None,
        enabled: |state| state.tabs.len() > 1,
        run: |state| set_layout(state, LayoutMode::TileHorizontal),
        menu: Some(
            MenuPlacement::new(Menu::Window, 20)
                .checked(|state| state.layout == LayoutMode::TileHorizontal),
        ),
    });
    registry.register(Action {
        id: TILE_VERTICAL,
        label: "Tile Vertically",
        shortcut: None,
        enabled: |state| state.tabs.len() > 1,
        run: |state| set_layout(state, LayoutMode::TileVertical),
        menu: Some(
            MenuPlacement::new(Menu::Window, 30)
                .checked(|state| state.layout == LayoutMode::TileVertical),
        ),
    });
    registry.register(Action {
        id: CLOSE_ALL,
        label: "Close All",
        shortcut: None,
        enabled: |state| !state.tabs.is_empty(),
        run: |state| state.close_all_tabs(),
        menu: Some(MenuPlacement::new(Menu::Window, 40).separator_before()),
    });
}

pub(crate) fn set_layout(state: &mut UiState, layout: LayoutMode) {
    if state.layout != layout {
        state.layout = layout;
        state.ctx.request_repaint();
    }
}

/// Splits `area` into `count` equal panes with a gap. For `stacked` the panes
/// are rows (Tile Horizontally); otherwise columns (Tile Vertically).
pub(crate) fn pane_rects(area: Rect, count: usize, stacked: bool, gap: f32) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![area];
    }
    let total_gap = gap * (count as f32 - 1.0);
    let mut rects = Vec::with_capacity(count);
    if stacked {
        let height = ((area.height() - total_gap) / count as f32).max(0.0);
        for index in 0..count {
            let top = area.top() + index as f32 * (height + gap);
            rects.push(Rect::from_x_y_ranges(area.x_range(), top..=(top + height)));
        }
    } else {
        let width = ((area.width() - total_gap) / count as f32).max(0.0);
        for index in 0..count {
            let left = area.left() + index as f32 * (width + gap);
            rects.push(Rect::from_x_y_ranges(left..=(left + width), area.y_range()));
        }
    }
    rects
}

pub(crate) fn central_ui(ui: &mut Ui, state: &mut UiState) {
    match state.layout {
        LayoutMode::None | LayoutMode::Cascade => view::central_ui(ui, state),
        LayoutMode::TileHorizontal => tile_ui(ui, state, true),
        LayoutMode::TileVertical => tile_ui(ui, state, false),
    }
}

fn tile_ui(ui: &mut Ui, state: &mut UiState, stacked: bool) {
    let count = state.tabs.len();
    if count <= 1 {
        view::central_ui(ui, state);
        return;
    }
    let area = ui.available_rect_before_wrap();
    let rects = pane_rects(area, count, stacked, PANE_GAP);
    let original_active = state.active;
    let pointer_click = ui.input(|input| {
        input
            .pointer
            .primary_clicked()
            .then(|| input.pointer.interact_pos())
            .flatten()
    });
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let mut activated = None;

    for (index, rect) in rects.into_iter().enumerate() {
        let tab_id = state.tabs[index].id;
        // Header strip naming the pane (also a click target to activate it).
        let header_height = 20.0;
        let body_rect = Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + header_height),
            rect.max,
        );
        let header_rect = Rect::from_min_max(
            rect.min,
            egui::pos2(rect.right(), rect.top() + header_height),
        );

        let title = state.tabs[index].display_name();
        let follow = state.tabs[index].view.follow;
        let suffix = if follow { " (following)" } else { "" };

        state.active = Some(index);
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("quacktail_tile_header", tab_id))
                .max_rect(header_rect),
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new(format!("{title}{suffix}")).strong());
                });
            },
        );
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("quacktail_tile_pane", tab_id))
                .max_rect(body_rect),
            |ui| {
                view::central_ui(ui, state);
            },
        );
        ui.painter()
            .rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
        if let Some(pos) = pointer_click {
            if rect.contains(pos) {
                activated = Some(index);
            }
        }
    }

    if let Some(index) = activated {
        state.activate_tab(index);
    } else {
        state.active = original_active;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1000.0, 600.0))
    }

    #[test]
    fn vertical_tiles_split_width_into_columns() {
        let rects = pane_rects(area(), 4, false, 4.0);
        assert_eq!(rects.len(), 4);
        let expected_w = (1000.0 - 12.0) / 4.0;
        for (index, rect) in rects.iter().enumerate() {
            assert!((rect.width() - expected_w).abs() < 0.01);
            assert!((rect.top() - 0.0).abs() < 0.01);
            assert!((rect.bottom() - 600.0).abs() < 0.01);
            let expected_left = index as f32 * (expected_w + 4.0);
            assert!((rect.left() - expected_left).abs() < 0.01);
        }
        // Gaps between panes.
        assert!((rects[1].left() - rects[0].right() - 4.0).abs() < 0.01);
    }

    #[test]
    fn horizontal_tiles_split_height_into_rows() {
        let rects = pane_rects(area(), 3, true, 4.0);
        assert_eq!(rects.len(), 3);
        let expected_h = (600.0 - 8.0) / 3.0;
        for (index, rect) in rects.iter().enumerate() {
            assert!((rect.height() - expected_h).abs() < 0.01);
            assert!((rect.left() - 0.0).abs() < 0.01);
            assert!((rect.right() - 1000.0).abs() < 0.01);
            let expected_top = index as f32 * (expected_h + 4.0);
            assert!((rect.top() - expected_top).abs() < 0.01);
        }
    }

    #[test]
    fn zero_or_one_pane_is_trivial() {
        assert!(pane_rects(area(), 0, false, 4.0).is_empty());
        assert_eq!(pane_rects(area(), 1, true, 4.0), vec![area()]);
    }
}
