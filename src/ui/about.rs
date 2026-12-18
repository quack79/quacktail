// SPDX-License-Identifier: GPL-3.0-only
//! About dialog: application identity, bundled icon, licence summary and
//! links to the project repository and third-party licence notices.

use eframe::egui;

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::ui::UiState;

pub(crate) const ABOUT: ActionId = ActionId("help.about");

const ABOUT_OPEN_ID: &str = "quacktail_about_open";
const ABOUT_ICON_ID: &str = "quacktail_about_icon";
const ABOUT_TITLE: &str = "About QuackTail";
const APP_NAME: &str = "QuackTail";
const COPYRIGHT: &str = "Copyright (c) 2026 quack79";
const LICENSE: &str = "Licensed under the GNU General Public License v3.0 only (GPL-3.0-only).";
const SOURCE_LABEL: &str = "Source code";
const SOURCE_URL: &str = "https://github.com/quack79/quacktail-rs";
const LICENSES_LABEL: &str = "Third-party licences";
const LICENSES_URL: &str =
    "https://github.com/quack79/quacktail-rs/blob/main/THIRD-PARTY-LICENSES.html";

fn open_about(state: &mut UiState) {
    state.ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new(ABOUT_OPEN_ID), true);
    });
}

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: ABOUT,
        label: "About QuackTail",
        shortcut: None,
        enabled: |_| true,
        run: open_about,
        menu: Some(MenuPlacement::new(Menu::Help, 10)),
    });
}

fn about_icon(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(ABOUT_ICON_ID);
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(texture);
    }

    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon/quacktail-256.png"))
            .ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    let texture = ctx.load_texture(ABOUT_ICON_ID, image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    Some(texture)
}

pub(crate) fn window(ctx: &egui::Context) {
    let open_id = egui::Id::new(ABOUT_OPEN_ID);
    let mut open = ctx.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    if !open {
        return;
    }

    let mut close_clicked = false;
    egui::Window::new(ABOUT_TITLE)
        .collapsible(false)
        .resizable(false)
        .default_width(360.0)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                if let Some(texture) = about_icon(ctx) {
                    ui.add(
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                            .fit_to_exact_size(egui::vec2(96.0, 96.0)),
                    );
                    ui.add_space(8.0);
                }
                ui.heading(APP_NAME);
                let version = crate::platform::VERSION;
                ui.label(format!("Version {version}"));
                ui.add_space(8.0);
                ui.label(COPYRIGHT);
                ui.label(LICENSE);
                ui.add_space(8.0);
                if ui.link(SOURCE_LABEL).clicked() {
                    crate::platform::open_url(SOURCE_URL);
                }
                if ui.link(LICENSES_LABEL).clicked() {
                    crate::platform::open_url(LICENSES_URL);
                }
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close_clicked = true;
                }
            });
        });

    if !open || close_clicked {
        ctx.data_mut(|d| {
            d.insert_temp(open_id, false);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_text_does_not_mention_snaketail() {
        let text = format!(
            "{ABOUT_TITLE} {APP_NAME} {COPYRIGHT} {LICENSE} {SOURCE_LABEL} {LICENSES_LABEL}"
        );
        assert!(!text.to_ascii_lowercase().contains("snaketail"));
    }

    #[test]
    fn about_icon_decodes() {
        let icon = eframe::icon_data::from_png_bytes(include_bytes!(
            "../../assets/icon/quacktail-256.png"
        ))
        .expect("bundled about icon is a valid PNG");
        assert!(icon.width > 0 && icon.height > 0);
        assert_eq!(
            icon.rgba.len(),
            icon.width as usize * icon.height as usize * 4
        );
    }
}
