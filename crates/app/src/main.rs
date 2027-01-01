//! The Better Legacy window. The command line tool is `better-legacy-cli`.

// No console window.
#![windows_subsystem = "windows"]

mod app;
mod background;
mod draft;
mod icons;
mod problem;
mod screens;
mod state;
mod theme;
mod worker;

use std::ffi::OsString;
use std::path::PathBuf;

use better_legacy_core::{APP_NAME, HttpFetcher, default_data_dir};
use eframe::egui;

fn main() {
    if let Err(message) = run() {
        // There is no console to print to.
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(APP_NAME)
            .set_description(message)
            .show();
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let data_dir = data_dir(std::env::args_os().skip(1))?;
    let fetcher = HttpFetcher::new().map_err(|error| error.to_string())?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_app_id("better-legacy")
            .with_inner_size([1280.0, 960.0])
            .with_min_inner_size([960.0, 640.0])
            .with_clamp_size_to_monitor_size(true)
            .with_icon(window_icon()),
        centered: true,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |context| Ok(Box::new(app::App::new(context, data_dir, fetcher)?))),
    )
    .map_err(|error| format!("Could not open the window: {error}"))
}

/// `--data-dir <path>`, or the default place.
fn data_dir(mut arguments: impl Iterator<Item = OsString>) -> Result<PathBuf, String> {
    let chosen = match arguments.next() {
        None => None,
        Some(option) if option == "--data-dir" => arguments.next().map(PathBuf::from),
        Some(_) => None,
    };
    let data_dir = chosen
        .or_else(default_data_dir)
        .ok_or("No default data directory. Start with --data-dir <path>.")?;
    std::path::absolute(data_dir).map_err(|error| format!("Bad data directory: {error}"))
}

/// Our own icon: the letters "BL" in pixels on a teal square.
fn window_icon() -> egui::IconData {
    const SIZE: u32 = 64;
    const LETTERS: [&str; 7] = [
        "####. #....",
        "#...# #....",
        "#...# #....",
        "####. #....",
        "#...# #....",
        "#...# #....",
        "####. #####",
    ];
    const PIXEL: u32 = 5;
    let (left, top) = ((SIZE - 11 * PIXEL) / 2, (SIZE - 7 * PIXEL) / 2);
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let letter = x >= left
                && y >= top
                && LETTERS
                    .get(((y - top) / PIXEL) as usize)
                    .and_then(|row| row.as_bytes().get(((x - left) / PIXEL) as usize))
                    == Some(&b'#');
            // Rounded corners.
            let corner = |at: u32| at.min(SIZE - 1 - at);
            let outside = corner(x) + corner(y) < 6;
            rgba.extend_from_slice(&match (outside, letter) {
                (true, _) => [0, 0, 0, 0],
                (false, true) => [240, 244, 246, 255],
                (false, false) => [36, 108, 118, 255],
            });
        }
    }
    egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}
