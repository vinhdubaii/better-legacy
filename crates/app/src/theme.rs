//! Colours, type and widget style: translucent dark panels, flat grey widgets.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};

pub const TEXT: Color32 = Color32::from_rgb(208, 211, 214);
pub const WEAK_TEXT: Color32 = Color32::from_rgb(160, 168, 175);
pub const ERROR_TEXT: Color32 = Color32::from_rgb(255, 150, 140);
/// Lists and text fields.
pub const WELL: Color32 = Color32::from_rgb(37, 41, 45);
pub const LINE: Color32 = Color32::from_rgb(112, 132, 146);
const SELECTION: Color32 = Color32::from_rgb(73, 108, 170);
const WIDGET: Color32 = Color32::from_rgb(74, 77, 81);
const HOVERED: Color32 = Color32::from_rgb(88, 92, 97);
const PRESSED: Color32 = Color32::from_rgb(63, 66, 70);
const BORDER: Color32 = Color32::from_rgb(101, 106, 111);

/// The family of headings and the large button.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn install(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
            (TextStyle::Heading, FontId::new(19.0, bold())),
        ]
        .into();

        let spacing = &mut style.spacing;
        spacing.item_spacing = egui::vec2(6.0, 4.0);
        spacing.button_padding = egui::vec2(8.0, 2.0);
        spacing.interact_size.y = 22.0;
        spacing.icon_width = 14.0;
        spacing.icon_width_inner = 9.0;
        spacing.combo_height = 320.0;

        let visuals = &mut style.visuals;
        visuals.override_text_color = None;
        visuals.selection.bg_fill = SELECTION;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.extreme_bg_color = WELL;
        visuals.window_fill = Color32::from_rgb(45, 49, 53);
        visuals.window_stroke = Stroke::new(1.0, BORDER);
        visuals.window_corner_radius = CornerRadius::same(4);
        visuals.menu_corner_radius = CornerRadius::same(3);
        visuals.error_fg_color = ERROR_TEXT;
        visuals.slider_trailing_fill = true;

        let widgets = &mut visuals.widgets;
        widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        for (widget, fill, border) in [
            (&mut widgets.inactive, WIDGET, BORDER),
            (&mut widgets.hovered, HOVERED, LINE),
            (&mut widgets.active, PRESSED, SELECTION),
            (&mut widgets.open, PRESSED, SELECTION),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, border);
            widget.fg_stroke = Stroke::new(1.0, TEXT);
            widget.corner_radius = CornerRadius::same(3);
            widget.expansion = 0.0;
        }
    });
}

/// Uses Segoe UI where Windows has it, which also covers more scripts than the
/// built-in font. Nothing is shipped with the launcher.
fn fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windows = std::env::var_os("WINDIR").map(std::path::PathBuf::from);
    let mut load = |name: &str, file: &str| {
        let bytes = std::fs::read(windows.as_ref()?.join("Fonts").join(file)).ok()?;
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        Some(name.to_owned())
    };
    let regular = load("segoe", "segoeui.ttf");
    let heavy = load("segoe-bold", "segoeuib.ttf");

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(regular) = regular {
        proportional.insert(0, regular);
    }
    let mut family = proportional.clone();
    if let Some(heavy) = heavy {
        family.insert(0, heavy);
    }
    fonts.families.insert(bold(), family);
    ctx.set_fonts(fonts);
}
