# Today's Weather

A small, cross-platform desktop GUI app written in Rust using [`eframe` / `egui`](https://github.com/emilk/egui) and the free [Open-Meteo](https://open-meteo.com/) APIs (no API key required) under the CC BY 4.0 data licence.

## Features

- **Today's forecast** for any city in the world (defaults to London on launch)
- **City search** via the Open-Meteo Geocoding API with a picker when multiple places match
- **Current conditions**: temperature, feels-like, condition description, custom vector weather icon (consistent across Windows, Linux, and macOS — no emoji font issues), and today's high/low
- **Metrics grid**: humidity, wind speed & compass direction, precipitation total & max chance, UV index, combined sunrise/sunset, and atmospheric pressure with a 24-hour trend arrow
- **Interactive temperature curve**: hover over the chart to inspect any hour's temperature, condition, and rain probability
- **Hourly forecast strip**: scrollable hourly cards with the current hour highlighted
- **Instant °C / °F toggle** (switches temperatures, wind speed between km/h and mph, precipitation between mm and in, and pressure between hPa and mmHg)
- **Non-blocking requests**: fetches weather on a background thread using `ureq` + `rustls` (`ring` backend)

## Requirements

- [Rust](https://rustup.rs/) 1.95 or newer (edition 2024)

### Linux system packages

`eframe` needs standard X11/Wayland/OpenGL development libraries at link/runtime:

```bash
# Ubuntu / Debian
sudo apt-get install -y libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libxkbcommon-dev libwayland-dev libgl1-mesa-dev

# Fedora
sudo dnf install -y libxcb-devel libxkbcommon-devel wayland-devel mesa-libGL-devel

# Arch Linux
sudo pacman -S libxcb libxkbcommon wayland mesa
```

On **Windows** and **macOS**, no extra system libraries are required (Windows release builds automatically suppress the console window via `windows_subsystem = "windows"`).

## Build & Run

```bash
# Run in debug mode
cargo run

# Build optimized binary
cargo build --release

# Run unit tests
cargo test
```

The compiled executable will be at:

- **Linux / macOS**: `target/release/weather-app`
- **Windows**: `target\release\weather-app.exe`

## Project Layout

- `src/main.rs` — Window setup and app entry point
- `src/app.rs` — `egui` UI, background worker channel, search, metrics grid, temperature chart, and hourly strip
- `src/icons.rs` — Vector weather icons painted with `egui::Painter`
- `src/weather.rs` — Open-Meteo Geocoding & Forecast client, WMO weather code mapping, unit conversions, and unit tests
