//! Entry point for the cross-platform "Today's Weather" desktop application.
//!
//! Configures the native OS window via `eframe` and hands control to
//! [`app::WeatherApp`]. To reuse the weather client or vector icons in another
//! project, copy `src/weather.rs` (no GUI dependency) and/or `src/icons.rs`.

// On Windows release builds, run as a GUI subsystem binary so launching the
// executable does not open an extra console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod icons;
mod weather;

use app::WeatherApp;
use eframe::egui;

fn main() -> eframe::Result {
    // Configure the initial and minimum window dimensions in logical pixels
    // (automatically scaled for HiDPI displays by eframe/winit).
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Today's Weather")
            .with_inner_size([560.0, 720.0])
            .with_min_inner_size([430.0, 520.0]),
        ..Default::default()
    };

    // Start the native event loop. `WeatherApp::new` kicks off the initial
    // background fetch immediately using the default location (London).
    eframe::run_native(
        "Today's Weather",
        options,
        Box::new(|cc| Ok(Box::new(WeatherApp::new(cc)))),
    )
}
