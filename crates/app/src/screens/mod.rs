//! Where the panels go, and the pieces they share.

mod accounts;
mod home;
mod overlays;
mod preferences;
mod versions;

use better_legacy_core::{FabricVersion, ManifestVersion, VersionType, current_fabric};
use eframe::egui::{
    self, Align2, Pos2, Rect, Role, Sense, Stroke, TextStyle, Ui, UiBuilder, Vec2, WidgetInfo,
    pos2, vec2,
};

use crate::app::{App, CAN_LOG_IN};
use crate::state::Screen;
use crate::theme;

/// The password field of the Ely.by form.
#[cfg(debug_assertions)]
pub const PASSWORD_ID: &str = "ely password";

/// Release builds have one more line: the note about signing in.
const MAIN: Vec2 = vec2(284.0, if CAN_LOG_IN { 232.0 } else { 252.0 });
const PREFERENCES: Vec2 = vec2(600.0, 362.0);
const VERSIONS: Vec2 = vec2(300.0, 360.0);
const ACCOUNT_LIST: Vec2 = vec2(300.0, 324.0);
const ACCOUNT_SIDE: Vec2 = vec2(326.0, 324.0);
const GAP: f32 = 16.0;

pub fn draw(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let window = ui.max_rect();
    app.background.paint(ui.painter(), window);
    let center = window.center();
    let centered = |size| Rect::from_center_size(center, size);
    // Two panels side by side, each centred vertically.
    let pair = |left: Vec2, right: Vec2| {
        let x = center.x - (left.x + GAP + right.x) / 2.0;
        let at = |x, size: Vec2| Rect::from_min_size(pos2(x, center.y - size.y / 2.0), size);
        (at(x, left), at(x + left.x + GAP, right))
    };
    let mut place = |app: &mut App, rect, padding, add: &mut dyn FnMut(&mut App, &mut Ui)| {
        panel(app, ui, window, rect, padding, add);
    };

    match app.screen {
        Screen::Home => place(app, centered(MAIN), vec2(23.0, 22.0), &mut home::show),
        Screen::Preferences => {
            let (main, side) = pair(MAIN, PREFERENCES);
            place(app, main, vec2(23.0, 22.0), &mut home::show);
            place(app, side, vec2(16.0, 18.0), &mut |app, ui| {
                preferences::show(app, ui, frame);
            });
        }
        Screen::Versions => {
            place(
                app,
                centered(VERSIONS),
                vec2(15.0, 14.0),
                &mut versions::show,
            );
        }
        Screen::Accounts | Screen::AddAccount => {
            let adding = app.screen == Screen::AddAccount;
            let (list, side) = pair(ACCOUNT_LIST, ACCOUNT_SIDE);
            place(app, list, vec2(15.0, 13.0), &mut accounts::list);
            place(app, side, vec2(15.0, 13.0), &mut |app, ui| {
                if adding {
                    accounts::add(app, ui);
                } else {
                    accounts::help(app, ui);
                }
            });
        }
    }

    overlays::status(app, ui, window);
    overlays::dialog(app, ui.ctx());
}

/// A frosted panel with `add` inside it.
fn panel(
    app: &mut App,
    ui: &mut Ui,
    window: Rect,
    rect: Rect,
    padding: Vec2,
    add: &mut dyn FnMut(&mut App, &mut Ui),
) {
    app.background.panel(ui.painter(), window, rect);
    // Panels of different screens must not share widget IDs.
    let builder = UiBuilder::new()
        .id_salt((rect.width() as i32, rect.left() as i32))
        .max_rect(rect.shrink2(padding));
    ui.scope_builder(builder, |ui| add(app, ui));
}

/// A thin horizontal rule across the panel.
fn separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme::LINE),
    );
}

/// A line of a list: `text` on the left and `note` on the right.
fn row(ui: &mut Ui, selected: bool, text: &str, note: &str) -> egui::Response {
    let size = vec2(ui.available_width(), 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, text));
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if selected {
            ui.painter()
                .rect_filled(rect, 0.0, visuals.selection.bg_fill);
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, 0.0, visuals.widgets.hovered.bg_fill);
        }
        let font = TextStyle::Body.resolve(ui.style());
        let write = |at: Pos2, anchor, text, color| {
            ui.painter().text(at, anchor, text, font.clone(), color);
        };
        let left = rect.left_center() + vec2(6.0, 0.0);
        write(left, Align2::LEFT_CENTER, text, theme::TEXT);
        let right = rect.right_center() - vec2(6.0, 0.0);
        write(right, Align2::RIGHT_CENTER, note, theme::WEAK_TEXT);
    }
    response
}

/// A dark box that fills the panel down to `below` points above its bottom.
fn list_box(ui: &mut Ui, below: f32, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), ui.available_height() - below);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::WELL);
    // A child that takes no space of its own: the box already has it, even when
    // there is nothing inside.
    let mut inside = ui.new_child(UiBuilder::new().max_rect(rect.shrink(1.0)));
    inside.shrink_clip_rect(rect);
    inside.spacing_mut().item_spacing.y = 0.0;
    add(&mut inside);
}

/// Such as "Fabric 1.20.1".
fn fabric_title(version: &FabricVersion) -> String {
    format!("Fabric {}", version.game)
}

/// One Fabric version for each Minecraft version, newest Minecraft first, or
/// none if the preferences hide them.
fn fabric_list(app: &App) -> Vec<&FabricVersion> {
    if !app.settings.preferences.modified {
        return Vec::new();
    }
    let mut versions = current_fabric(&app.fabric);
    if let Some(manifest) = &app.manifest {
        let position = |game: &str| manifest.versions.iter().position(|v| v.id == game);
        versions.sort_by_cached_key(|version| position(&version.game));
    }
    versions
}

/// Such as "Release 26.4.1".
fn title(version: &ManifestVersion) -> String {
    let kind = match version.kind {
        VersionType::Release => "Release",
        VersionType::Snapshot => "Snapshot",
        VersionType::OldBeta => "Beta",
        VersionType::OldAlpha => "Alpha",
        VersionType::Other(_) => "Version",
    };
    format!("{kind} {}", version.id)
}
