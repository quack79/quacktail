// SPDX-License-Identifier: GPL-3.0-only
//! Main window state: position, size and maximized state restored on startup
//! (clamped onto a visible monitor), saved on exit, and Always on top.

use eframe::egui::{self, Pos2, ViewportCommand, WindowLevel};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::config::WindowState;
use crate::ui::UiState;

pub(crate) const ALWAYS_ON_TOP: ActionId = ActionId("window.always_on_top");

/// Minimum restored inner size (matches the window's `min_inner_size`).
const MIN_WIDTH: f32 = 800.0;
const MIN_HEIGHT: f32 = 500.0;

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: ALWAYS_ON_TOP,
        label: "Always on top",
        shortcut: None,
        enabled: |_| true,
        run: |state| state.set_always_on_top(!state.always_on_top),
        menu: Some(MenuPlacement::new(Menu::File, 25).checked(|state| state.always_on_top)),
    });
}

/// Window geometry computed from saved settings and the available monitor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RestoredWindow {
    pub position: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub maximized: bool,
}

/// Clamps the saved window size and position onto the monitor (`None` when the
/// monitor size is not known yet, in which case no clamping is applied).
pub(crate) fn compute_restore(
    state: &WindowState,
    monitor_size: Option<[f32; 2]>,
) -> RestoredWindow {
    let monitor = monitor_size.filter(|[w, h]| *w > 1.0 && *h > 1.0);

    let size = match (state.width, state.height) {
        (Some(width), Some(height)) => {
            let mut width = width as f32;
            let mut height = height as f32;
            if let Some([monitor_w, monitor_h]) = monitor {
                width = width.clamp(MIN_WIDTH.min(monitor_w), monitor_w);
                height = height.clamp(MIN_HEIGHT.min(monitor_h), monitor_h);
            } else {
                width = width.max(MIN_WIDTH);
                height = height.max(MIN_HEIGHT);
            }
            Some([width, height])
        }
        _ => None,
    };

    let position = match (state.x, state.y) {
        (Some(x), Some(y)) => {
            let mut x = x as f32;
            let mut y = y as f32;
            if let Some([monitor_w, monitor_h]) = monitor {
                let width = size.map_or(MIN_WIDTH, |s| s[0]);
                let height = size.map_or(MIN_HEIGHT, |s| s[1]);
                x = x.clamp(0.0, (monitor_w - width).max(0.0));
                y = y.clamp(0.0, (monitor_h - height).max(0.0));
            }
            Some([x, y])
        }
        _ => None,
    };

    RestoredWindow {
        position,
        size,
        maximized: state.maximized,
    }
}

/// Updates the tracked window state from the viewport rectangles observed this
/// frame. While maximized or minimized the last normal bounds are kept, so
/// unmaximizing later restores the window the user had.
pub(crate) fn observe_window(
    state: &mut WindowState,
    outer_rect: Option<[f32; 4]>,
    inner_rect: Option<[f32; 2]>,
    maximized: Option<bool>,
    minimized: Option<bool>,
) {
    if let Some(maximized) = maximized {
        state.maximized = maximized;
    }
    if maximized.unwrap_or(false) || minimized.unwrap_or(false) {
        return;
    }
    if let Some([x, y, _, _]) = outer_rect {
        if x.is_finite() && y.is_finite() {
            state.x = Some(x.round() as i32);
            state.y = Some(y.round() as i32);
        }
    }
    if let Some([width, height]) = inner_rect {
        if width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0 {
            state.width = Some(width.round() as u32);
            state.height = Some(height.round() as u32);
        }
    }
}

fn apply_restore(ctx: &egui::Context, window: &WindowState, monitor_size: Option<[f32; 2]>) {
    let restored = compute_restore(window, monitor_size);
    if let Some([width, height]) = restored.size {
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(width, height)));
    }
    if let Some([x, y]) = restored.position {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y)));
    }
    if restored.maximized {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
    }
}

impl UiState {
    pub(crate) fn set_always_on_top(&mut self, on: bool) {
        self.always_on_top = on;
        self.settings.always_on_top = on;
        let level = if on {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        self.ctx
            .send_viewport_cmd(ViewportCommand::WindowLevel(level));
        self.persist_settings();
    }

    /// Restores the saved window geometry on the first frames (once the monitor
    /// size is known) and keeps the tracked state current while running.
    pub(crate) fn window_frame_sync(&mut self, ctx: &egui::Context) {
        if !self.window_restore_done {
            let monitor_size = ctx.input(|input| input.viewport().monitor_size);
            if monitor_size.is_some() {
                self.window_restore_done = true;
                self.window_skip_tracking = 2;
                let monitor = monitor_size.map(|size| [size.x, size.y]);
                apply_restore(ctx, &self.settings.window, monitor);
                if self.always_on_top {
                    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
                }
            }
        }
        if self.window_skip_tracking > 0 {
            self.window_skip_tracking -= 1;
            return;
        }

        let (outer_rect, inner_rect, maximized, minimized) = ctx.input(|input| {
            let viewport = input.viewport();
            (
                viewport
                    .outer_rect
                    .map(|rect| [rect.min.x, rect.min.y, rect.width(), rect.height()]),
                viewport
                    .inner_rect
                    .map(|rect| [rect.width(), rect.height()]),
                viewport.maximized,
                viewport.minimized,
            )
        });
        observe_window(
            &mut self.settings.window,
            outer_rect,
            inner_rect,
            maximized,
            minimized,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> WindowState {
        WindowState {
            x,
            y,
            width,
            height,
            maximized: false,
        }
    }

    #[test]
    fn restore_keeps_visible_window_unchanged() {
        let saved = state(Some(100), Some(80), Some(1200), Some(800));
        let restored = compute_restore(&saved, Some([1920.0, 1080.0]));
        assert_eq!(restored.position, Some([100.0, 80.0]));
        assert_eq!(restored.size, Some([1200.0, 800.0]));
        assert!(!restored.maximized);
    }

    #[test]
    fn restore_clamps_offscreen_position_onto_monitor() {
        let saved = state(Some(5000), Some(4000), Some(1200), Some(800));
        let restored = compute_restore(&saved, Some([1920.0, 1080.0]));
        assert_eq!(restored.position, Some([720.0, 280.0]));
        assert_eq!(restored.size, Some([1200.0, 800.0]));

        let negative = state(Some(-900), Some(-400), Some(1200), Some(800));
        let restored = compute_restore(&negative, Some([1920.0, 1080.0]));
        assert_eq!(restored.position, Some([0.0, 0.0]));
    }

    #[test]
    fn restore_clamps_size_to_monitor_and_minimum() {
        let huge = state(Some(0), Some(0), Some(9000), Some(7000));
        let restored = compute_restore(&huge, Some([2560.0, 1440.0]));
        assert_eq!(restored.size, Some([2560.0, 1440.0]));
        assert_eq!(restored.position, Some([0.0, 0.0]));

        let tiny = state(Some(10), Some(10), Some(100), Some(80));
        let restored = compute_restore(&tiny, Some([1920.0, 1080.0]));
        assert_eq!(restored.size, Some([MIN_WIDTH, MIN_HEIGHT]));
    }

    #[test]
    fn restore_without_monitor_size_keeps_saved_values() {
        let saved = state(Some(3000), Some(200), Some(1400), Some(900));
        let restored = compute_restore(&saved, None);
        assert_eq!(restored.position, Some([3000.0, 200.0]));
        assert_eq!(restored.size, Some([1400.0, 900.0]));
    }

    #[test]
    fn restore_preserves_maximized_flag_without_bounds() {
        let mut saved = state(None, None, None, None);
        saved.maximized = true;
        let restored = compute_restore(&saved, Some([1920.0, 1080.0]));
        assert!(restored.maximized);
        assert_eq!(restored.position, None);
        assert_eq!(restored.size, None);
    }

    #[test]
    fn observe_tracks_normal_bounds_and_keeps_them_when_maximized() {
        let mut saved = state(None, None, None, None);
        observe_window(
            &mut saved,
            Some([120.4, 60.6, 1300.0, 900.0]),
            Some([1280.0, 860.0]),
            Some(false),
            Some(false),
        );
        assert_eq!(
            saved,
            WindowState {
                x: Some(120),
                y: Some(61),
                width: Some(1280),
                height: Some(860),
                maximized: false,
            }
        );

        observe_window(
            &mut saved,
            Some([0.0, 0.0, 1920.0, 1080.0]),
            Some([1920.0, 1050.0]),
            Some(true),
            Some(false),
        );
        assert!(saved.maximized);
        assert_eq!(saved.width, Some(1280));
        assert_eq!(saved.height, Some(860));
        assert_eq!(saved.x, Some(120));

        observe_window(&mut saved, None, None, Some(false), Some(true));
        assert!(!saved.maximized);
        assert_eq!(saved.width, Some(1280));
    }
}
