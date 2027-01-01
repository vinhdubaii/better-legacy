//! The window background and the frosted panels drawn over it.

use eframe::egui::{
    self, Color32, ColorImage, Painter, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions,
    Vec2, pos2, vec2,
};
use image::RgbImage;
use image::imageops::{self, FilterType};

/// Present if `assets/background.jpg` existed at build time.
#[cfg(has_background)]
const IMAGE: Option<&[u8]> = Some(include_bytes!("../assets/background.jpg"));
#[cfg(not(has_background))]
const IMAGE: Option<&[u8]> = None;

/// Larger images are scaled down, which every graphics card can hold.
const MAX_SIDE: u32 = 2048;
/// The blurred copy is small: blurring hides the lack of detail.
const BLURRED_WIDTH: u32 = 320;

const PANEL_FILL: Color32 = Color32::from_rgba_premultiplied(16, 21, 26, 128);
const PANEL_BORDER: Color32 = Color32::from_rgba_premultiplied(34, 36, 38, 40);

pub struct Background {
    sharp: TextureHandle,
    blurred: TextureHandle,
}

impl Background {
    /// Decodes and blurs the image once.
    pub fn new(ctx: &egui::Context) -> Self {
        let decoded = IMAGE.and_then(|bytes| image::load_from_memory(bytes).ok());
        let mut sharp = decoded.map_or_else(gradient, |image| image.into_rgb8());
        let (width, height) = sharp.dimensions();
        let longest = width.max(height);
        if longest > MAX_SIDE {
            let fit = |side: u32| (side * MAX_SIDE / longest).max(1);
            sharp = imageops::resize(&sharp, fit(width), fit(height), FilterType::Triangle);
        }
        let (width, height) = sharp.dimensions();
        let small_height = (height * BLURRED_WIDTH / width).max(1);
        let small = imageops::resize(&sharp, BLURRED_WIDTH, small_height, FilterType::Triangle);
        let blurred = imageops::blur(&small, 4.0);

        let load = |name, image: &RgbImage| {
            let size = [image.width() as usize, image.height() as usize];
            let pixels = ColorImage::from_rgb(size, image.as_raw());
            ctx.load_texture(name, pixels, TextureOptions::LINEAR)
        };
        Self {
            sharp: load("background", &sharp),
            blurred: load("background-blurred", &blurred),
        }
    }

    /// Covers `window` with the image.
    pub fn paint(&self, painter: &Painter, window: Rect) {
        let uv = cover_uv(self.sharp.resolution_vec2(), window.size());
        painter.image(self.sharp.id(), window, uv, Color32::WHITE);
    }

    /// A translucent dark panel over the part of the blurred image behind it.
    pub fn panel(&self, painter: &Painter, window: Rect, panel: Rect) {
        let uv = cover_uv(self.sharp.resolution_vec2(), window.size());
        let behind = |point: egui::Pos2| uv.min + (point - window.min) / window.size() * uv.size();
        let part = Rect::from_min_max(behind(panel.min), behind(panel.max));
        painter.image(self.blurred.id(), panel, part, Color32::WHITE);
        painter.rect(
            panel,
            0.0,
            PANEL_FILL,
            Stroke::new(1.0, PANEL_BORDER),
            StrokeKind::Inside,
        );
    }
}

/// The part of an image to draw so that it covers `area` without distortion:
/// centred, and cropped on the two sides that stick out.
fn cover_uv(image: Vec2, area: Vec2) -> Rect {
    let scale = (area.x / image.x).max(area.y / image.y);
    let shown = vec2(area.x / scale / image.x, area.y / scale / image.y);
    Rect::from_center_size(pos2(0.5, 0.5), shown)
}

/// Stands in until there is an image: an evening sky over dark land.
fn gradient() -> RgbImage {
    const STOPS: [(f32, [f32; 3]); 4] = [
        (0.0, [31.0, 58.0, 82.0]),
        (0.55, [58.0, 108.0, 132.0]),
        (0.64, [38.0, 82.0, 80.0]),
        (1.0, [18.0, 36.0, 32.0]),
    ];
    let (width, height) = (640, 480);
    RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32 / width as f32, y as f32 / height as f32);
        let next = STOPS
            .iter()
            .position(|(at, _)| *at >= y)
            .unwrap_or(STOPS.len() - 1)
            .max(1);
        let ((from, low), (to, high)) = (STOPS[next - 1], STOPS[next]);
        let part = (y - from) / (to - from);
        // A soft glow near the horizon keeps the panels from looking flat.
        let glow = (1.0 - ((x - 0.68).powi(2) * 9.0 + (y - 0.5).powi(2) * 30.0)).max(0.0) * 28.0;
        image::Rgb(std::array::from_fn(|channel| {
            (low[channel] + (high[channel] - low[channel]) * part + glow) as u8
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_covers_the_window_without_distortion() {
        // A wide window cuts the top and bottom off a square image.
        let uv = cover_uv(vec2(100.0, 100.0), vec2(200.0, 100.0));
        assert_eq!(uv, Rect::from_min_max(pos2(0.0, 0.25), pos2(1.0, 0.75)));

        // A tall window cuts off the sides.
        let uv = cover_uv(vec2(200.0, 100.0), vec2(100.0, 100.0));
        assert_eq!(uv, Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0)));
    }
}
