//! Icons drawn as shapes, so the launcher ships no icon font or image.

use std::f32::consts::{PI, TAU};

use eframe::egui::{
    self, Color32, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Feedback,
    Folder,
    Refresh,
    Menu,
    Home,
    Plus,
    Trash,
    Download,
    Cross,
    Back,
    Gear,
    #[cfg(debug_assertions)]
    Person,
    Lock,
}

/// Draws `icon` centred in `rect`.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let size = rect.width().min(rect.height());
    let origin = rect.center() - Vec2::splat(size / 2.0);
    // Points are given in a square 16 units wide.
    let at = |x: f32, y: f32| origin + vec2(x, y) * (size / 16.0);
    let unit = size / 16.0;
    let line = Stroke::new(1.6 * unit, color);
    let fill = |points: Vec<Pos2>| {
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    };
    let block = |x0, y0, x1, y1| {
        painter.rect_filled(Rect::from_min_max(at(x0, y0), at(x1, y1)), unit, color);
    };
    let path = |points: Vec<Pos2>| {
        painter.add(Shape::line(points, line));
    };
    let arc = |x: f32, y: f32, radius: f32, from: f32, to: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|step| {
                let angle = from + (to - from) * step as f32 / 16.0;
                at(x + radius * angle.cos(), y + radius * angle.sin())
            })
            .collect()
    };

    match icon {
        Icon::Feedback => {
            let back = Rect::from_min_max(at(1.0, 2.0), at(11.0, 9.0));
            painter.rect_stroke(back, 3.0 * unit, line, StrokeKind::Middle);
            let front = Rect::from_min_max(at(6.0, 6.5), at(15.0, 12.5));
            painter.rect_stroke(front, 3.0 * unit, line, StrokeKind::Middle);
            fill(vec![at(3.0, 9.0), at(6.0, 9.0), at(2.5, 12.0)]);
            fill(vec![at(10.5, 12.5), at(13.5, 12.5), at(13.5, 15.0)]);
        }
        Icon::Folder => {
            path(vec![
                at(2.0, 12.5),
                at(2.0, 3.0),
                at(6.0, 3.0),
                at(7.5, 5.0),
                at(13.0, 5.0),
                at(13.0, 7.0),
            ]);
            fill(vec![
                at(4.0, 7.0),
                at(16.0, 7.0),
                at(13.0, 13.5),
                at(1.5, 13.5),
            ]);
        }
        Icon::Refresh => {
            path(arc(8.0, 8.0, 5.2, PI * 1.05, PI * 1.78));
            path(arc(8.0, 8.0, 5.2, PI * 0.05, PI * 0.78));
            fill(vec![at(14.6, 1.8), at(14.6, 7.0), at(9.4, 7.0)]);
            fill(vec![at(1.4, 14.2), at(1.4, 9.0), at(6.6, 9.0)]);
        }
        Icon::Menu => {
            block(2.0, 2.5, 14.0, 4.7);
            block(2.0, 6.9, 14.0, 9.1);
            block(2.0, 11.3, 14.0, 13.5);
        }
        Icon::Home => {
            fill(vec![at(8.0, 1.5), at(16.0, 8.5), at(0.0, 8.5)]);
            block(3.0, 8.0, 6.5, 14.5);
            block(9.5, 8.0, 13.0, 14.5);
            block(6.0, 8.0, 10.0, 10.0);
        }
        Icon::Plus => {
            let square = Rect::from_min_max(at(1.5, 1.5), at(14.5, 14.5));
            painter.rect_filled(square, 3.0 * unit, color);
            let cut = Stroke::new(2.2 * unit, crate::theme::WELL);
            painter.line_segment([at(4.0, 8.0), at(12.0, 8.0)], cut);
            painter.line_segment([at(8.0, 4.0), at(8.0, 12.0)], cut);
        }
        Icon::Trash => {
            block(2.0, 3.0, 14.0, 4.8);
            block(6.0, 1.0, 10.0, 3.0);
            fill(vec![
                at(3.3, 6.0),
                at(12.7, 6.0),
                at(11.8, 15.0),
                at(4.2, 15.0),
            ]);
        }
        Icon::Download => {
            block(6.3, 1.0, 9.7, 6.5);
            fill(vec![at(3.0, 6.0), at(13.0, 6.0), at(8.0, 11.0)]);
            block(1.5, 12.5, 14.5, 15.0);
        }
        Icon::Cross => {
            let thick = Stroke::new(3.0 * unit, color);
            painter.line_segment([at(3.5, 3.5), at(12.5, 12.5)], thick);
            painter.line_segment([at(12.5, 3.5), at(3.5, 12.5)], thick);
        }
        Icon::Back => {
            fill(vec![at(1.0, 8.0), at(8.0, 1.5), at(8.0, 14.5)]);
            block(7.0, 6.0, 15.0, 10.0);
        }
        Icon::Gear => {
            painter.circle_stroke(at(8.0, 8.0), 4.0 * unit, Stroke::new(3.0 * unit, color));
            for tooth in 0..8 {
                let angle = tooth as f32 * TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                let point = |radius: f32| at(8.0 + radius * cos, 8.0 + radius * sin);
                painter.line_segment([point(4.5), point(7.5)], Stroke::new(2.6 * unit, color));
            }
        }
        #[cfg(debug_assertions)]
        Icon::Person => {
            painter.circle_stroke(at(8.0, 8.0), 7.2 * unit, line);
            painter.circle_filled(at(8.0, 6.2), 2.6 * unit, color);
            fill(arc(8.0, 13.6, 4.2, PI, TAU));
        }
        Icon::Lock => {
            path(arc(8.0, 6.5, 3.6, PI, TAU));
            path(vec![at(4.4, 6.5), at(4.4, 8.0)]);
            path(vec![at(11.6, 6.5), at(11.6, 8.0)]);
            block(2.5, 7.5, 13.5, 14.5);
        }
    }
}

/// A button showing only an icon. `name` is its tooltip and what screen readers
/// say.
pub fn button(ui: &mut Ui, size: Vec2, icon: Icon, name: &str, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = response.on_hover_text(name);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    if ui.is_rect_visible(rect) {
        let visuals = if enabled {
            ui.style().interact(&response)
        } else {
            &ui.visuals().widgets.inactive
        };
        let dim = |color: Color32| {
            if enabled {
                color
            } else {
                color.gamma_multiply(0.45)
            }
        };
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            dim(visuals.weak_bg_fill),
            visuals.bg_stroke,
            StrokeKind::Inside,
        );
        let square = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
        paint(ui.painter(), square, icon, dim(crate::theme::TEXT));
    }
    response
}

/// An icon as part of a line of text.
pub fn inline(ui: &mut Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
    paint(ui.painter(), rect, icon, crate::theme::TEXT);
}

/// A wide button with an icon on the left.
pub fn labelled(ui: &mut Ui, size: Vec2, icon: Icon, text: &str, enabled: bool) -> egui::Response {
    let button = egui::Button::new("").min_size(size);
    let response = ui.add_enabled(enabled, button);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let color = if enabled {
        crate::theme::TEXT
    } else {
        crate::theme::WEAK_TEXT.gamma_multiply(0.7)
    };
    let rect = response.rect;
    let square =
        Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), Vec2::splat(20.0));
    paint(ui.painter(), square, icon, color);
    ui.painter().text(
        pos2(rect.left() + 52.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::TextStyle::Button.resolve(ui.style()),
        color,
    );
    response
}
