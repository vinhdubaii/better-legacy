//! The preferences, beside the main panel. Nothing applies until Save.

use better_legacy_core::{MAX_MEMORY, MIN_MEMORY, Preferences};
use eframe::egui::{
    Align, Align2, Button, DragValue, Layout, RichText, Slider, TextEdit, Ui, vec2,
};

use crate::app::App;
use crate::draft::Draft;
use crate::icons::{self, Icon};
use crate::state::Screen;
use crate::theme;

const LABEL_WIDTH: f32 = 110.0;

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    ui.spacing_mut().item_spacing.y = 7.0;
    row(ui, "Game folder:", |ui| {
        let browse = vec2(84.0, 22.0);
        let field = ui.available_width() - browse.x - ui.spacing().item_spacing.x;
        ui.add(TextEdit::singleline(&mut app.draft.game_dir).desired_width(field - 8.0));
        let button = Button::new("Browse…").min_size(browse);
        if ui.add_enabled(!app.picking_folder, button).clicked() {
            app.browse(frame);
        }
    });
    row(ui, "Window size:", |ui| {
        let width = ui.available_width() / 2.0 - 24.0;
        let field = |text| {
            TextEdit::singleline(text)
                .desired_width(width)
                .align(Align2::CENTER_CENTER)
                .char_limit(5)
        };
        ui.add(field(&mut app.draft.width));
        ui.label("x");
        ui.add(field(&mut app.draft.height));
    });
    row(ui, "", |ui| {
        ui.checkbox(&mut app.draft.fullscreen, "Fullscreen");
    });
    row(ui, "Version list:", |ui| {
        ui.vertical(|ui| {
            ui.checkbox(&mut app.draft.snapshots, "Snapshots");
            ui.checkbox(&mut app.draft.old_releases, "Old releases (before 1.7.10)");
            ui.checkbox(
                &mut app.draft.modified,
                "Modified (Fabric, Quilt, NeoForge)",
            );
            ui.checkbox(&mut app.draft.only_installed, "Only installed");
        });
    });
    row(ui, "Memory (RAM):", |ui| {
        ui.add_enabled_ui(!app.draft.auto_memory, |ui| {
            ui.spacing_mut().slider_width = 270.0;
            let range = MIN_MEMORY..=MAX_MEMORY;
            let slider = Slider::new(&mut app.draft.memory, range.clone())
                .step_by(256.0)
                .show_value(false);
            ui.add(slider);
            ui.add(
                DragValue::new(&mut app.draft.memory)
                    .range(range)
                    .suffix(" MiB"),
            );
        });
        ui.checkbox(&mut app.draft.auto_memory, "Auto");
    });
    row(ui, "", |ui| {
        let hint = if app.draft.auto_memory {
            "Auto uses the amount each version recommends."
        } else {
            "The most memory Minecraft may use."
        };
        ui.label(RichText::new(hint).small().color(theme::WEAK_TEXT));
    });
    let error = app.form_error.unwrap_or_default();
    ui.colored_label(theme::ERROR_TEXT, error);

    ui.horizontal(|ui| {
        let home = 44.0;
        let width = ui.available_width() - home - ui.spacing().item_spacing.x;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // `add_sized` centres the text.
            let size = vec2(width, 24.0);
            if ui.add_sized(size, Button::new("Save")).clicked() {
                app.save_preferences();
            }
            if ui
                .add_sized(size, Button::new("Reset to defaults"))
                .clicked()
            {
                let defaults = Preferences::default();
                app.draft = Draft::new(&defaults, &app.default_game_dir());
                app.form_error = None;
            }
        });
        if icons::button(ui, vec2(home, 48.0), Icon::Home, "Home", true).clicked() {
            app.show(Screen::Home);
        }
    });
}

/// A label on the left and widgets beside it.
fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let size = vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(LABEL_WIDTH);
            ui.label(label);
        });
        add(ui);
    });
}
