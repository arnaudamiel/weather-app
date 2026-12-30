//! Vector weather icon renderer built on `egui::Painter`.
//!
//! All shapes scale proportionally to the allocated [`Rect`], so the same
//! functions work for both large hero icons (e.g. `78×78`) and compact hourly
//! thumbnails (`30×30`). Painting geometry directly avoids relying on OS emoji
//! fonts, guaranteeing identical appearance across Windows, Linux, and macOS.
//!
//! # Reuse
//! Copy this file into any `eframe`/`egui` project and pass your own icon enum
//! (or reuse [`WeatherIcon`] from `weather.rs`).

use crate::weather::WeatherIcon;
use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::TAU;

/// Draws a crisp vector weather icon centered inside `rect`.
///
/// # Parameters
/// - `painter`: Target `egui` painter for the current window or widget.
/// - `rect`: Bounding box for the icon; drawing scales to `min(width, height)`.
/// - `icon`: Weather category mapped from an Open-Meteo WMO code.
/// - `mask_bg`: Background color behind the icon. Used by the crescent moon
///   icons to punch out the dark cutout circle cleanly against any card fill.
pub fn draw_weather_icon(painter: &Painter, rect: Rect, icon: WeatherIcon, mask_bg: Color32) {
    let s = rect.width().min(rect.height());
    let c = rect.center();

    match icon {
        WeatherIcon::ClearDay => draw_sun(painter, c, s * 0.44),
        WeatherIcon::ClearNight => draw_moon(painter, c, s * 0.34, mask_bg),
        WeatherIcon::PartlyCloudyDay => {
            // Paint the sun first so the foreground cloud overlaps it naturally.
            draw_sun(painter, c + Vec2::new(s * 0.14, -s * 0.12), s * 0.28);
            draw_cloud(
                painter,
                c + Vec2::new(-s * 0.05, s * 0.09),
                s * 0.72,
                Color32::from_rgb(225, 234, 246),
            );
        }
        WeatherIcon::PartlyCloudyNight => {
            draw_moon(
                painter,
                c + Vec2::new(s * 0.16, -s * 0.14),
                s * 0.20,
                mask_bg,
            );
            draw_cloud(
                painter,
                c + Vec2::new(-s * 0.05, s * 0.09),
                s * 0.72,
                Color32::from_rgb(186, 200, 222),
            );
        }
        WeatherIcon::Cloudy => {
            // Two layered clouds (darker behind, brighter in front) add depth.
            draw_cloud(
                painter,
                c + Vec2::new(s * 0.08, -s * 0.06),
                s * 0.62,
                Color32::from_rgb(138, 156, 182),
            );
            draw_cloud(
                painter,
                c + Vec2::new(-s * 0.04, s * 0.09),
                s * 0.76,
                Color32::from_rgb(198, 211, 228),
            );
        }
        WeatherIcon::Fog => {
            draw_cloud(
                painter,
                c + Vec2::new(0.0, -s * 0.08),
                s * 0.68,
                Color32::from_rgb(172, 187, 206),
            );
            // Two horizontal mist bars below the cloud; clamp width for tiny icons.
            let stroke = Stroke::new((s * 0.06).max(1.4), Color32::from_rgb(154, 173, 198));
            for (i, w) in [(0.0_f32, 0.30_f32), (1.0, 0.24)] {
                let y = c.y + s * (0.20 + i * 0.13);
                painter.line_segment(
                    [Pos2::new(c.x - s * w, y), Pos2::new(c.x + s * w, y)],
                    stroke,
                );
            }
        }
        WeatherIcon::Drizzle => {
            draw_cloud(
                painter,
                c + Vec2::new(0.0, -s * 0.10),
                s * 0.74,
                Color32::from_rgb(172, 190, 214),
            );
            // Staggered two-row dot pattern to distinguish drizzle from heavier rain.
            let drop_color = Color32::from_rgb(112, 196, 255);
            let r = (s * 0.04).max(1.2);
            for dx in [-0.18_f32, 0.0, 0.18] {
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y + s * 0.24), r, drop_color);
            }
            for dx in [-0.09_f32, 0.09] {
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y + s * 0.36), r, drop_color);
            }
        }
        WeatherIcon::Rain => {
            draw_cloud(
                painter,
                c + Vec2::new(0.0, -s * 0.12),
                s * 0.76,
                Color32::from_rgb(154, 174, 202),
            );
            // Three angled rain streaks falling slightly to the left.
            let stroke = Stroke::new((s * 0.055).max(1.4), Color32::from_rgb(88, 180, 255));
            for dx in [-0.20_f32, -0.02, 0.16] {
                let start = Pos2::new(c.x + s * dx, c.y + s * 0.19);
                let end = Pos2::new(c.x + s * (dx - 0.07), c.y + s * 0.37);
                painter.line_segment([start, end], stroke);
            }
        }
        WeatherIcon::Snow => {
            draw_cloud(
                painter,
                c + Vec2::new(0.0, -s * 0.11),
                s * 0.74,
                Color32::from_rgb(184, 200, 222),
            );
            // Scattered pale circles represent snowflakes clearly even at 30px.
            let flake = Color32::from_rgb(232, 244, 255);
            let r = (s * 0.045).max(1.4);
            for (dx, dy) in [
                (-0.18_f32, 0.22_f32),
                (0.0, 0.28),
                (0.18, 0.22),
                (-0.09, 0.36),
                (0.09, 0.36),
            ] {
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y + s * dy), r, flake);
            }
        }
        WeatherIcon::Thunderstorm => {
            draw_cloud(
                painter,
                c + Vec2::new(0.0, -s * 0.12),
                s * 0.76,
                Color32::from_rgb(122, 138, 166),
            );
            // Split the lightning bolt into two triangles because
            // `Shape::convex_polygon` only triangulates convex shapes reliably.
            let yellow = Color32::from_rgb(255, 214, 84);
            let top_tri = vec![
                Pos2::new(c.x + s * 0.05, c.y + s * 0.07),
                Pos2::new(c.x - s * 0.11, c.y + s * 0.25),
                Pos2::new(c.x + s * 0.05, c.y + s * 0.25),
            ];
            let bot_tri = vec![
                Pos2::new(c.x - s * 0.04, c.y + s * 0.20),
                Pos2::new(c.x + s * 0.12, c.y + s * 0.20),
                Pos2::new(c.x - s * 0.07, c.y + s * 0.42),
            ];
            painter.add(Shape::convex_polygon(top_tri, yellow, Stroke::NONE));
            painter.add(Shape::convex_polygon(bot_tri, yellow, Stroke::NONE));
        }
    }
}

/// Paints a glowing sun disc with 8 evenly spaced rays around `center`.
fn draw_sun(painter: &Painter, center: Pos2, radius: f32) {
    let core_r = radius * 0.54;
    let ray_inner = radius * 0.72;
    let ray_outer = radius * 0.98;
    let glow = Color32::from_rgba_unmultiplied(255, 198, 72, 42);
    let sun_color = Color32::from_rgb(255, 196, 61);
    let ray_stroke = Stroke::new((radius * 0.12).max(1.3), sun_color);

    painter.circle_filled(center, radius * 0.78, glow);
    for i in 0..8 {
        let angle = (i as f32) * (TAU / 8.0);
        let dir = Vec2::new(angle.cos(), angle.sin());
        painter.line_segment([center + dir * ray_inner, center + dir * ray_outer], ray_stroke);
    }
    painter.circle_filled(center, core_r, sun_color);
}

/// Paints a crescent moon by drawing a full disc and masking the upper-right
/// portion with `mask_bg` (must match the background behind the icon).
fn draw_moon(painter: &Painter, center: Pos2, radius: f32, mask_bg: Color32) {
    let moon_color = Color32::from_rgb(228, 224, 186);
    painter.circle_filled(center, radius, moon_color);
    painter.circle_filled(
        center + Vec2::new(radius * 0.42, -radius * 0.24),
        radius * 0.84,
        mask_bg,
    );
}

/// Paints a simple stylized cloud from three overlapping circles and a rounded base.
fn draw_cloud(painter: &Painter, center: Pos2, width: f32, color: Color32) {
    let h = width * 0.34;
    let base_y = center.y + h * 0.42;
    painter.circle_filled(Pos2::new(center.x - width * 0.24, base_y - h * 0.18), h * 0.62, color);
    painter.circle_filled(Pos2::new(center.x - width * 0.04, base_y - h * 0.52), h * 0.78, color);
    painter.circle_filled(Pos2::new(center.x + width * 0.21, base_y - h * 0.20), h * 0.58, color);
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(center.x - width * 0.24, base_y - h * 0.26),
            Pos2::new(center.x + width * 0.22, base_y + h * 0.44),
        ),
        h * 0.25,
        color,
    );
}
