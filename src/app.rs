//! `eframe`/`egui` desktop UI for displaying today's weather forecast.
//!
//! # Architecture & Reuse Notes
//! - **Non-blocking I/O**: Network requests run on short-lived `std::thread`
//!   workers that send results back over an `mpsc::channel` and call
//!   `ctx.request_repaint()` so the UI stays responsive without Tokio.
//! - **Stale-response protection**: Every request receives a monotonically
//!   increasing ID (`request_counter`). If a user triggers a new search or city
//!   switch before an older request finishes, the outdated response is dropped
//!   in [`WeatherApp::poll_messages`].
//! - **eframe 0.38 lifecycle**: Background messages are drained in
//!   [`eframe::App::logic`] (which still runs while hidden) and rendering
//!   happens in [`eframe::App::ui`].

use crate::icons::draw_weather_icon;
use crate::weather::{
    HourlyPoint, Location, UnitSystem, WeatherForecast, build_agent, describe_wmo,
    fetch_today_forecast, format_date_label, format_time_hm, parse_hour, search_locations,
    wind_compass,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use ureq::Agent;

// --- Dark slate-blue theme palette ---
// Grouped at the top so the app can be restyled by tweaking these constants.
const BG_COLOR: Color32 = Color32::from_rgb(14, 19, 30);
const CARD_BG: Color32 = Color32::from_rgb(22, 30, 46);
const CARD_BG_ALT: Color32 = Color32::from_rgb(27, 37, 56);
const CARD_BORDER: Color32 = Color32::from_rgb(42, 56, 82);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 242, 250);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 170, 194);
const TEXT_MUTED: Color32 = Color32::from_rgb(108, 124, 148);
const ACCENT_BLUE: Color32 = Color32::from_rgb(92, 178, 255);
const ACCENT_BLUE_DIM: Color32 = Color32::from_rgba_premultiplied(24, 52, 82, 170);
const ACCENT_WARM: Color32 = Color32::from_rgb(255, 196, 82);
const ERROR_BG: Color32 = Color32::from_rgb(66, 26, 32);
const ERROR_BORDER: Color32 = Color32::from_rgb(168, 66, 76);
const ERROR_TEXT: Color32 = Color32::from_rgb(255, 194, 198);

/// Results sent from background HTTP worker threads back to the UI thread.
///
/// Each variant carries a request ID so stale responses can be discarded.
enum WorkerMessage {
    /// Forecast result plus its request ID; the forecast is boxed to keep the
    /// message enum small (`WeatherForecast` is much larger than `Vec<Location>`).
    ForecastLoaded(u64, Result<Box<WeatherForecast>, String>),
    /// Search result plus its request ID, used to discard replies from old searches.
    LocationsFound(u64, Result<Vec<Location>, String>),
}

/// Top-level application state owning HTTP workers, search state, and UI settings.
pub struct WeatherApp {
    /// Shared HTTP client (cheap to clone across worker threads).
    agent: Agent,
    /// Sends completed background requests to the UI thread.
    tx: Sender<WorkerMessage>,
    /// Receives worker results without blocking the UI event loop.
    rx: Receiver<WorkerMessage>,
    /// Monotonic ID generator for matching worker responses to active requests.
    request_counter: u64,
    /// Only results matching these IDs may update the current UI state.
    active_forecast_req: Option<u64>,
    active_search_req: Option<u64>,

    /// Text currently entered in the city search field.
    search_query: String,
    /// Candidate locations returned by the latest search.
    search_results: Vec<Location>,
    /// Tracks whether a search ran so we can show "No matching locations" safely.
    search_attempted: bool,

    /// Location shown in the header and used for forecast requests.
    current_location: Location,
    /// Most recently accepted forecast for `current_location`.
    forecast: Option<WeatherForecast>,
    /// Display units; changing this only reformats existing measurements.
    units: UnitSystem,

    /// Whether a forecast request is currently pending.
    loading_forecast: bool,
    /// Whether a location search is currently pending.
    loading_search: bool,
    /// Most recent request error to display in the UI.
    error_message: Option<String>,
    /// Ensures global `egui` visuals are applied once instead of every frame.
    style_configured: bool,
}

impl WeatherApp {
    /// Initializes application state and triggers the first forecast fetch.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = mpsc::channel();
        let agent = build_agent();
        let default_location = Location::default_london();

        let mut app = Self {
            agent,
            tx,
            rx,
            request_counter: 0,
            active_forecast_req: None,
            active_search_req: None,
            search_query: String::new(),
            search_results: Vec::new(),
            search_attempted: false,
            current_location: default_location.clone(),
            forecast: None,
            units: UnitSystem::Metric,
            loading_forecast: false,
            loading_search: false,
            error_message: None,
            style_configured: false,
        };

        app.request_forecast(default_location, &cc.egui_ctx);
        app
    }

    /// Allocates a unique ID shared by forecast and search requests.
    ///
    /// The active request IDs let `poll_messages` ignore late replies after
    /// the user has started a newer request.
    fn next_id(&mut self) -> u64 {
        self.request_counter += 1;
        self.request_counter
    }

    /// Spawns a background thread to fetch today's forecast for `location`.
    fn request_forecast(&mut self, location: Location, ctx: &egui::Context) {
        let req_id = self.next_id();
        self.active_forecast_req = Some(req_id);
        self.current_location = location.clone();
        self.loading_forecast = true;
        self.error_message = None;
        self.search_results.clear();
        self.search_attempted = false;

        let agent = self.agent.clone();
        let tx = self.tx.clone();
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            let result = fetch_today_forecast(&agent, &location).map(Box::new);
            let _ = tx.send(WorkerMessage::ForecastLoaded(req_id, result));
            // Wake the event loop so the UI updates immediately upon completion.
            ctx_clone.request_repaint();
        });
    }

    /// Spawns a background thread to search Open-Meteo for `self.search_query`.
    fn request_search(&mut self, ctx: &egui::Context) {
        let query = self.search_query.trim().to_string();
        if query.is_empty() {
            self.error_message = Some("Please enter a city name to search.".to_string());
            return;
        }

        let req_id = self.next_id();
        self.active_search_req = Some(req_id);
        self.loading_search = true;
        self.error_message = None;
        self.search_results.clear();
        self.search_attempted = true;

        let agent = self.agent.clone();
        let tx = self.tx.clone();
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            let result = search_locations(&agent, &query);
            let _ = tx.send(WorkerMessage::LocationsFound(req_id, result));
            ctx_clone.request_repaint();
        });
    }

    /// Drains all completed worker messages without blocking the UI thread.
    fn poll_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMessage::ForecastLoaded(req_id, result) => {
                    // Ignore responses superseded by a newer forecast request.
                    if self.active_forecast_req != Some(req_id) {
                        continue;
                    }
                    self.loading_forecast = false;
                    self.active_forecast_req = None;
                    match result {
                        Ok(forecast) => {
                            self.forecast = Some(*forecast);
                            self.error_message = None;
                        }
                        Err(err) => {
                            self.error_message = Some(err);
                        }
                    }
                }
                WorkerMessage::LocationsFound(req_id, result) => {
                    // Ignore responses superseded by a newer search request.
                    if self.active_search_req != Some(req_id) {
                        continue;
                    }
                    self.loading_search = false;
                    self.active_search_req = None;
                    match result {
                        Ok(locations) => {
                            // Auto-select when there is only one match to save a click.
                            if locations.len() == 1 {
                                let only = locations.into_iter().next().expect("checked len == 1");
                                self.request_forecast(only, ctx);
                            } else {
                                self.search_results = locations;
                            }
                        }
                        Err(err) => {
                            self.error_message = Some(err);
                        }
                    }
                }
            }
        }
    }

    /// Applies the custom dark theme and spacing rules to the `egui` context.
    fn apply_theme(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG_COLOR;
        visuals.window_fill = CARD_BG;
        visuals.override_text_color = Some(TEXT_PRIMARY);
        visuals.widgets.inactive.bg_fill = CARD_BG_ALT;
        visuals.widgets.inactive.weak_bg_fill = CARD_BG_ALT;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, CARD_BORDER);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 52, 78);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 52, 78);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
        visuals.widgets.active.bg_fill = Color32::from_rgb(46, 66, 98);
        visuals.widgets.active.corner_radius = CornerRadius::same(8);
        visuals.extreme_bg_color = Color32::from_rgb(16, 22, 34);
        visuals.selection.bg_fill = Color32::from_rgb(42, 92, 148);
        ctx.set_visuals(visuals);

        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = Vec2::new(8.0, 8.0);
            style.spacing.button_padding = Vec2::new(10.0, 6.0);
        });
    }

    /// Returns the standard rounded card container used across sections.
    fn card_frame() -> Frame {
        Frame::NONE
            .fill(CARD_BG)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(14))
    }

    /// Renders the top toolbar: city search input, Search, Refresh, and `°C`/`°F` toggle.
    fn render_header(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            // Reserve horizontal space for the buttons so the text box flexes cleanly.
            let reserved_width = 215.0;
            let input_width = (ui.available_width() - reserved_width).max(120.0);

            let response = ui.add_sized(
                Vec2::new(input_width, 32.0),
                TextEdit::singleline(&mut self.search_query)
                    .hint_text("Search city (e.g. Tokyo, Paris)...")
                    .margin(Margin::symmetric(10, 6)),
            );

            // Submit search when the user presses Enter inside the text field.
            let enter_pressed = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter_pressed {
                self.request_search(&ctx);
            }

            if ui
                .add_enabled(
                    !self.loading_search,
                    egui::Button::new("Search").min_size(Vec2::new(62.0, 32.0)),
                )
                .clicked()
            {
                self.request_search(&ctx);
            }

            if ui
                .add_enabled(
                    !self.loading_forecast,
                    egui::Button::new("Refresh").min_size(Vec2::new(62.0, 32.0)),
                )
                .clicked()
            {
                let loc = self.current_location.clone();
                self.request_forecast(loc, &ctx);
            }

            // Segmented unit toggle; updates display formatting immediately with no API call.
            let is_metric = self.units == UnitSystem::Metric;
            let c_btn = egui::Button::new(
                RichText::new("°C").color(if is_metric { Color32::WHITE } else { TEXT_SECONDARY }),
            )
            .fill(if is_metric {
                Color32::from_rgb(38, 92, 152)
            } else {
                CARD_BG_ALT
            })
            .min_size(Vec2::new(34.0, 32.0));
            if ui.add(c_btn).clicked() {
                self.units = UnitSystem::Metric;
            }

            let f_btn = egui::Button::new(
                RichText::new("°F").color(if !is_metric { Color32::WHITE } else { TEXT_SECONDARY }),
            )
            .fill(if !is_metric {
                Color32::from_rgb(38, 92, 152)
            } else {
                CARD_BG_ALT
            })
            .min_size(Vec2::new(34.0, 32.0));
            if ui.add(f_btn).clicked() {
                self.units = UnitSystem::Imperial;
            }
        });
    }

    /// Renders search progress, a multi-city picker, or a "no matches" notice.
    fn render_search_results(&mut self, ui: &mut Ui) {
        if self.loading_search {
            Self::card_frame()
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Searching locations...").color(TEXT_SECONDARY));
                    });
                });
            return;
        }

        if self.search_results.len() > 1 {
            let ctx = ui.ctx().clone();
            // Defer state mutations until after borrowing `self.search_results` in the loop.
            let mut chosen: Option<Location> = None;
            let mut dismiss = false;

            Self::card_frame()
                .fill(CARD_BG_ALT)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Select a location")
                                .size(12.5)
                                .strong()
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Close").clicked() {
                                dismiss = true;
                            }
                        });
                    });
                    ui.add_space(4.0);

                    for loc in &self.search_results {
                        let label = loc.display_full();
                        let coords = format!("{:.2}, {:.2}", loc.latitude, loc.longitude);
                        let resp = ui.add(
                            egui::Button::new(RichText::new(label).color(TEXT_PRIMARY))
                                .frame_when_inactive(false)
                                .min_size(Vec2::new(ui.available_width(), 28.0)),
                        );
                        // Reveal lat/lon on hover to help distinguish same-named cities.
                        if resp.hovered() {
                            ui.painter().text(
                                resp.rect.right_center() - Vec2::new(10.0, 0.0),
                                Align2::RIGHT_CENTER,
                                coords,
                                FontId::proportional(11.0),
                                TEXT_MUTED,
                            );
                        }
                        if resp.clicked() {
                            chosen = Some(loc.clone());
                        }
                    }
                });

            if dismiss {
                self.search_results.clear();
                self.search_attempted = false;
            } else if let Some(loc) = chosen {
                self.search_query.clear();
                self.request_forecast(loc, &ctx);
            }
        } else if self.search_attempted && self.search_results.is_empty() && self.error_message.is_none()
        {
            Self::card_frame()
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("No matching locations found.")
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.search_attempted = false;
                            }
                        });
                    });
                });
        }
    }

    /// Renders a dismissible error banner with a Retry action when a request fails.
    fn render_error(&mut self, ui: &mut Ui) {
        let Some(err) = self.error_message.clone() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let mut retry = false;
        let mut dismiss = false;

        Frame::NONE
            .fill(ERROR_BG)
            .stroke(Stroke::new(1.0, ERROR_BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(err).color(ERROR_TEXT).size(12.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Dismiss").clicked() {
                            dismiss = true;
                        }
                        if ui.small_button("Retry").clicked() {
                            retry = true;
                        }
                    });
                });
            });

        if dismiss {
            self.error_message = None;
        } else if retry {
            let loc = self.current_location.clone();
            self.request_forecast(loc, &ctx);
        }
    }

    /// Renders the main summary card: location, timestamp, vector icon, temp, and high/low.
    fn render_hero_card(&self, ui: &mut Ui, forecast: &WeatherForecast) {
        let (condition, icon) = describe_wmo(forecast.current.weather_code, forecast.current.is_day);
        let subtitle = forecast.location.display_subtitle();
        let date_label = format_date_label(&forecast.current.time);
        let time_label = format_time_hm(&forecast.current.time);

        Self::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(&forecast.location.name)
                            .size(23.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    if !subtitle.is_empty() {
                        ui.label(RichText::new(subtitle).size(12.5).color(TEXT_SECONDARY));
                    }
                });

                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    ui.vertical(|ui| {
                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                            ui.label(RichText::new(date_label).size(12.5).color(TEXT_SECONDARY));
                            let tz_suffix = if forecast.timezone_abbr.is_empty() {
                                String::new()
                            } else {
                                format!(" {}", forecast.timezone_abbr)
                            };
                            ui.label(
                                RichText::new(format!("Updated {time_label}{tz_suffix}"))
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                });
            });

            ui.add_space(10.0);

            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(78.0), Sense::hover());
                // Pass `CARD_BG` so crescent moon icons blend seamlessly into the card.
                draw_weather_icon(ui.painter(), icon_rect, icon, CARD_BG);

                ui.add_space(8.0);

                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.units.format_temp_with_unit(forecast.current.temperature_c))
                            .size(44.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{condition}  •  Feels like {}",
                            self.units.format_temp_with_unit(forecast.current.feels_like_c)
                        ))
                        .size(13.0)
                        .color(TEXT_SECONDARY),
                    );
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Frame::NONE
                        .fill(CARD_BG_ALT)
                        .stroke(Stroke::new(1.0, CARD_BORDER))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "H  {}",
                                        self.units.format_temp(forecast.daily.temp_max_c)
                                    ))
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT_WARM),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "L  {}",
                                        self.units.format_temp(forecast.daily.temp_min_c)
                                    ))
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT_BLUE),
                                );
                            });
                        });
                });
            });
        });
    }

    /// Renders a responsive 3×2 grid of key daily/current metrics.
    fn render_metrics_grid(&self, ui: &mut Ui, forecast: &WeatherForecast) {
        let wind_dir = wind_compass(forecast.current.wind_direction_deg);
        // Compare with the forecast at the same local hour tomorrow to estimate
        // a full 24-hour change rather than just the next hourly step.
        let pressure_trend = pressure_24h_change(
            &forecast.current.time,
            forecast.current.pressure_hpa,
            &forecast.hourly,
        )
        .map(pressure_trend);
        let pressure_value = self.units.format_pressure(forecast.current.pressure_hpa);
        let pressure_note = pressure_trend
            .map(|(_, label)| label)
            .unwrap_or("Surface pressure");
        let items = [
            (
                "Humidity",
                format!("{:.0}%", forecast.current.humidity_pct.round()),
                "Current relative".to_string(),
            ),
            (
                "Wind",
                self.units.format_wind(forecast.current.wind_speed_kmh),
                format!("From {wind_dir} ({:.0}°)", forecast.current.wind_direction_deg.round()),
            ),
            (
                "Precipitation",
                self.units.format_precip(forecast.daily.precip_sum_mm),
                if forecast.current.precipitation_mm > 0.0 {
                    format!(
                        "Now {} • Max {:.0}%",
                        self.units.format_precip(forecast.current.precipitation_mm),
                        forecast.daily.precip_probability_max_pct.round()
                    )
                } else {
                    format!(
                        "Max chance {:.0}%",
                        forecast.daily.precip_probability_max_pct.round()
                    )
                },
            ),
            (
                "UV Index",
                format!("{:.1}", forecast.daily.uv_index_max),
                uv_level(forecast.daily.uv_index_max).to_string(),
            ),
            (
                "Sunrise / Sunset",
                format!("{} / {}", forecast.daily.sunrise, forecast.daily.sunset),
                "Local time".to_string(),
            ),
            ("Pressure", pressure_value, pressure_note.to_string()),
        ];

        let cols = 3;
        let gap = 8.0;
        let card_w = ((ui.available_width() - gap * ((cols - 1) as f32)) / cols as f32).max(110.0);

        for row in items.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (title, value, note) in row {
                    Frame::NONE
                        .fill(CARD_BG)
                        .stroke(Stroke::new(1.0, CARD_BORDER))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            // Subtract horizontal margin (12 * 2) + stroke (1 * 2) so 3 cards fit evenly.
                            ui.set_min_width(card_w - 26.0);
                            ui.set_max_width(card_w - 26.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(*title).size(11.5).color(TEXT_MUTED));
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(value)
                                            .size(16.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    if *title == "Pressure" {
                                        if let Some((direction, _)) = pressure_trend {
                                            let (rect, _) = ui.allocate_exact_size(
                                                Vec2::new(14.0, 17.0),
                                                Sense::hover(),
                                            );
                                            draw_pressure_trend(
                                                ui.painter(),
                                                rect,
                                                direction,
                                            );
                                        }
                                    }
                                });
                                ui.label(RichText::new(note).size(11.0).color(TEXT_SECONDARY));
                            });
                        });
                }
            });
        }
    }

    /// Draws an interactive hourly temperature line chart with hover tooltips.
    ///
    /// Painted directly with `egui::Painter` so no external charting crate is needed.
    fn render_temp_chart(&self, ui: &mut Ui, forecast: &WeatherForecast) {
        if forecast.hourly.len() < 2 {
            return;
        }
        let current_hour = parse_hour(&forecast.current.time);

        Self::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Today's Temperature Curve")
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let unit_label = match self.units {
                        UnitSystem::Metric => "°C",
                        UnitSystem::Imperial => "°F",
                    };
                    ui.label(
                        RichText::new(format!("Hover to inspect ({unit_label})"))
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
            ui.add_space(8.0);

            let height = 148.0;
            let width = ui.available_width().max(200.0);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

            // Inner plot area inset to leave room for Y-axis degree labels and X-axis hours.
            let pad_left = 36.0;
            let pad_right = 14.0;
            let pad_top = 14.0;
            let pad_bottom = 24.0;
            let plot = Rect::from_min_max(
                Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
                Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bottom),
            );

            // Pad the Y range by 16% above/below so the curve never hugs the frame edges.
            // Ensure a minimum span of 2 degrees to prevent flat-day division by zero.
            let temps: Vec<f64> = forecast
                .hourly
                .iter()
                .map(|h| self.units.convert_temp(h.temperature_c))
                .collect();
            let raw_min = temps.iter().copied().fold(f64::INFINITY, f64::min);
            let raw_max = temps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let span = (raw_max - raw_min).max(2.0);
            let min_t = raw_min - span * 0.16;
            let max_t = raw_max + span * 0.16;

            let painter = ui.painter();
            let grid_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(120, 142, 178, 38));

            // Draw three horizontal reference lines (max, midpoint, min) and their labels.
            for step in 0..=2 {
                let frac = step as f32 / 2.0;
                let y = plot.top() + frac * plot.height();
                let val = max_t - (frac as f64) * (max_t - min_t);
                painter.line_segment(
                    [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                    grid_stroke,
                );
                painter.text(
                    Pos2::new(plot.left() - 8.0, y),
                    Align2::RIGHT_CENTER,
                    format!("{:.0}°", val.round()),
                    FontId::proportional(11.0),
                    TEXT_MUTED,
                );
            }

            // Map each hourly temperature onto screen coordinates within `plot`.
            let n = forecast.hourly.len();
            let points: Vec<Pos2> = temps
                .iter()
                .enumerate()
                .map(|(i, &t)| {
                    let x = plot.left() + (i as f32 / (n - 1) as f32) * plot.width();
                    let norm_y = ((t - min_t) / (max_t - min_t)) as f32;
                    let y = plot.bottom() - norm_y * plot.height();
                    Pos2::new(x, y)
                })
                .collect();

            // Translucent fill underneath each segment using individual convex quads.
            for win in points.windows(2) {
                let p0 = win[0];
                let p1 = win[1];
                let quad = vec![
                    p0,
                    p1,
                    Pos2::new(p1.x, plot.bottom()),
                    Pos2::new(p0.x, plot.bottom()),
                ];
                painter.add(egui::Shape::convex_polygon(
                    quad,
                    Color32::from_rgba_unmultiplied(92, 178, 255, 28),
                    Stroke::NONE,
                ));
            }

            // Main temperature polyline.
            painter.add(egui::Shape::line(
                points.clone(),
                Stroke::new(2.2, ACCENT_BLUE),
            ));

            // X-axis hour labels every 4 hours, plus the final hour of the day.
            for (i, h) in forecast.hourly.iter().enumerate() {
                let show = i % 4 == 0 || i == n - 1;
                if show {
                    let label = format_time_hm(&h.time);
                    let short = label.split(':').next().unwrap_or(label);
                    painter.text(
                        Pos2::new(points[i].x, plot.bottom() + 13.0),
                        Align2::CENTER_CENTER,
                        format!("{short}h"),
                        FontId::proportional(10.5),
                        TEXT_MUTED,
                    );
                }
            }

            // Mark the current hour with a warm vertical guideline and highlighted dot.
            if let Some(ch) = current_hour
                && let Some(idx) = forecast.hourly.iter().position(|h| h.hour == Some(ch))
            {
                let p = points[idx];
                painter.line_segment(
                    [Pos2::new(p.x, plot.top()), Pos2::new(p.x, plot.bottom())],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 196, 82, 95)),
                );
                painter.circle_filled(p, 5.5, ACCENT_WARM);
                painter.circle_stroke(p, 5.5, Stroke::new(1.5, CARD_BG));
            }

            // Snap hover crosshair and tooltip to the nearest hourly sample.
            if let Some(mouse_pos) = response.hover_pos()
                && plot.expand2(Vec2::new(8.0, 12.0)).contains(mouse_pos)
            {
                let t = ((mouse_pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
                let idx = (t * (n - 1) as f32).round() as usize;
                let h = &forecast.hourly[idx];
                let p = points[idx];
                painter.line_segment(
                    [Pos2::new(p.x, plot.top()), Pos2::new(p.x, plot.bottom())],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(236, 242, 250, 90)),
                );
                painter.circle_filled(p, 4.5, TEXT_PRIMARY);
                painter.circle_stroke(p, 4.5, Stroke::new(1.5, ACCENT_BLUE));

                let (desc, _) = describe_wmo(h.weather_code, h.is_day);
                let tip_text = format!(
                    "{}  •  {}\n{}\nRain: {:.0}%",
                    format_time_hm(&h.time),
                    self.units.format_temp_with_unit(h.temperature_c),
                    desc,
                    h.precip_probability_pct.round(),
                );
                response.on_hover_text_at_pointer(tip_text);
            }
        });
    }

    /// Renders a horizontally scrollable row of compact hourly forecast cards.
    fn render_hourly_strip(&self, ui: &mut Ui, forecast: &WeatherForecast) {
        if forecast.hourly.is_empty() {
            return;
        }
        let current_hour = parse_hour(&forecast.current.time);

        Self::card_frame().show(ui, |ui| {
            ui.label(
                RichText::new("Hourly Forecast")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);

            ScrollArea::horizontal()
                .id_salt("hourly_strip_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        for h in &forecast.hourly {
                            let is_now = current_hour.is_some() && h.hour == current_hour;
                            let bg = if is_now { ACCENT_BLUE_DIM } else { CARD_BG_ALT };
                            let border = if is_now { ACCENT_BLUE } else { CARD_BORDER };
                            let (_, icon) = describe_wmo(h.weather_code, h.is_day);

                            let frame_resp = Frame::NONE
                                .fill(bg)
                                .stroke(Stroke::new(if is_now { 1.4 } else { 1.0 }, border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(8, 10))
                                .show(ui, |ui| {
                                    ui.set_min_width(48.0);
                                    ui.set_max_width(48.0);
                                    ui.vertical_centered(|ui| {
                                        let label = if is_now {
                                            "Now".to_string()
                                        } else {
                                            format_time_hm(&h.time).to_string()
                                        };
                                        ui.label(
                                            RichText::new(label)
                                                .size(11.5)
                                                .strong()
                                                .color(if is_now { ACCENT_BLUE } else { TEXT_SECONDARY }),
                                        );
                                        ui.add_space(4.0);
                                        let (icon_rect, _) =
                                            ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                                        draw_weather_icon(ui.painter(), icon_rect, icon, bg);
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(self.units.format_temp(h.temperature_c))
                                                .size(13.5)
                                                .strong()
                                                .color(TEXT_PRIMARY),
                                        );
                                        let rain_pct = h.precip_probability_pct.round();
                                        let rain_text = if rain_pct > 0.0 {
                                            format!("{rain_pct:.0}%")
                                        } else {
                                            "—".to_string()
                                        };
                                        let rain_color = if rain_pct > 0.0 {
                                            ACCENT_BLUE
                                        } else {
                                            TEXT_MUTED
                                        };
                                        ui.label(RichText::new(rain_text).size(10.5).color(rain_color));
                                    });
                                });

                            // Overpaint the border inside the rect bounds so rounded edges
                            // remain sharp inside the horizontal scroll viewport.
                            ui.painter().rect_stroke(
                                frame_resp.response.rect,
                                CornerRadius::same(10),
                                Stroke::new(if is_now { 1.4 } else { 1.0 }, border),
                                StrokeKind::Inside,
                            );
                        }
                    });
                });
        });
    }
}

impl eframe::App for WeatherApp {
    /// Polls background HTTP threads before each UI pass (and even while hidden).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_messages(ctx);
    }

    /// Renders the root window contents each frame.
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.style_configured {
            Self::apply_theme(&ctx);
            self.style_configured = true;
        }

        egui::CentralPanel::default()
            .frame(
                Frame::central_panel(&ctx.global_style())
                    .fill(BG_COLOR)
                    .inner_margin(Margin {
                        right: 24,
                        ..Margin::same(16)
                    }),
            )
            .show(ui, |ui| {
                self.render_header(ui);
                ui.add_space(6.0);
                self.render_search_results(ui);
                self.render_error(ui);

                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(forecast) = &self.forecast {
                            if self.loading_forecast {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new(format!(
                                            "Updating {}...",
                                            self.current_location.name
                                        ))
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                    );
                                });
                                ui.add_space(6.0);
                            }

                            self.render_hero_card(ui, forecast);
                            ui.add_space(10.0);
                            self.render_metrics_grid(ui, forecast);
                            ui.add_space(10.0);
                            self.render_temp_chart(ui, forecast);
                            ui.add_space(10.0);
                            self.render_hourly_strip(ui, forecast);
                        } else if self.loading_forecast {
                            ui.add_space(80.0);
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(format!(
                                        "Loading today's forecast for {}...",
                                        self.current_location.name
                                    ))
                                    .color(TEXT_SECONDARY),
                                );
                            });
                        } else {
                            ui.add_space(80.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("No forecast loaded yet.")
                                        .color(TEXT_SECONDARY),
                                );
                                ui.add_space(6.0);
                                if ui.button("Try Again").clicked() {
                                    let loc = self.current_location.clone();
                                    self.request_forecast(loc, &ctx);
                                }
                            });
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Weather data provided by")
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                            ui.hyperlink_to(
                                RichText::new("Open-Meteo").size(11.0).color(ACCENT_BLUE),
                                "https://open-meteo.com/",
                            );
                        });
                    });
            });
    }
}

/// Classifies a UV index value using the standard WHO exposure scale.
fn uv_level(uv: f64) -> &'static str {
    match uv {
        v if v < 3.0 => "Low",
        v if v < 6.0 => "Moderate",
        v if v < 8.0 => "High",
        v if v < 11.0 => "Very high",
        _ => "Extreme",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressureDirection {
    Rising,
    Falling,
    Steady,
}

/// Returns the pressure difference to the forecast at the same local hour tomorrow.
///
/// Returns `None` when the timestamp is invalid or that forecast hour has no pressure.
fn pressure_24h_change(
    current_time: &str,
    current_pressure_hpa: f64,
    hourly: &[HourlyPoint],
) -> Option<f64> {
    let current_date = current_time.get(..10)?;
    let current_hour = parse_hour(current_time)?;
    // Forecast timestamps are local ISO strings, so their date prefix sorts
    // chronologically and the matching hour identifies tomorrow's comparison.
    hourly
        .iter()
        .find(|hour| {
            hour.time
                .get(..10)
                .map(|date| date > current_date)
                .unwrap_or(false)
                && hour.hour == Some(current_hour)
        })
        .and_then(|hour| hour.pressure_hpa)
        .map(|pressure| pressure - current_pressure_hpa)
}

/// Maps a pressure change to its visual direction and matching card caption.
fn pressure_trend(change_hpa: f64) -> (PressureDirection, &'static str) {
    // Ignore changes of half a hectopascal or less to avoid a noisy arrow.
    match change_hpa {
        change if change > 0.5 => (PressureDirection::Rising, "Rising over 24h"),
        change if change < -0.5 => (PressureDirection::Falling, "Falling over 24h"),
        _ => (PressureDirection::Steady, "Steady over 24h"),
    }
}

/// Paints a rising, falling, or steady arrow inside the allocated card area.
fn draw_pressure_trend(painter: &egui::Painter, rect: Rect, direction: PressureDirection) {
    let center = rect.center();
    let stroke = Stroke::new(1.8, TEXT_PRIMARY);
    // Draw with vector strokes instead of a text glyph so the arrow works with
    // the bundled font on platforms that lack Unicode arrow characters.
    let (start, end, head_a, head_b) = match direction {
        PressureDirection::Rising => (
            Pos2::new(center.x, rect.bottom() - 2.0),
            Pos2::new(center.x, rect.top() + 2.0),
            Pos2::new(center.x - 4.0, rect.top() + 6.0),
            Pos2::new(center.x + 4.0, rect.top() + 6.0),
        ),
        PressureDirection::Falling => (
            Pos2::new(center.x, rect.top() + 2.0),
            Pos2::new(center.x, rect.bottom() - 2.0),
            Pos2::new(center.x - 4.0, rect.bottom() - 6.0),
            Pos2::new(center.x + 4.0, rect.bottom() - 6.0),
        ),
        PressureDirection::Steady => (
            Pos2::new(rect.left() + 2.0, center.y),
            Pos2::new(rect.right() - 2.0, center.y),
            Pos2::new(rect.right() - 6.0, center.y - 4.0),
            Pos2::new(rect.right() - 6.0, center.y + 4.0),
        ),
    };

    painter.line_segment([start, end], stroke);
    painter.line_segment([head_a, end], stroke);
    painter.line_segment([head_b, end], stroke);
}

#[cfg(test)]
mod tests {
    use super::{PressureDirection, pressure_24h_change, pressure_trend};
    use crate::weather::HourlyPoint;

    #[test]
    fn pressure_change_compares_with_the_same_hour_tomorrow() {
        let hourly = vec![
            HourlyPoint {
                time: "2026-12-30T10:00".to_string(),
                hour: Some(10),
                temperature_c: 0.0,
                pressure_hpa: Some(1009.0),
                precip_probability_pct: 0.0,
                weather_code: 0,
                is_day: true,
            },
            HourlyPoint {
                time: "2026-12-31T09:00".to_string(),
                hour: Some(9),
                temperature_c: 0.0,
                pressure_hpa: Some(1011.5),
                precip_probability_pct: 0.0,
                weather_code: 0,
                is_day: true,
            },
            HourlyPoint {
                time: "2026-12-31T10:00".to_string(),
                hour: Some(10),
                temperature_c: 0.0,
                pressure_hpa: Some(1012.0),
                precip_probability_pct: 0.0,
                weather_code: 0,
                is_day: true,
            },
        ];

        assert_eq!(
            pressure_24h_change("2026-12-30T09:00", 1010.0, &hourly),
            Some(1.5)
        );
    }

    #[test]
    fn pressure_change_is_unavailable_without_tomorrows_matching_hour() {
        assert_eq!(pressure_24h_change("not a timestamp", 1010.0, &[]), None);
    }

    #[test]
    fn pressure_trend_uses_a_deadband_for_small_changes() {
        assert_eq!(
            pressure_trend(0.6),
            (PressureDirection::Rising, "Rising over 24h")
        );
        assert_eq!(
            pressure_trend(-0.6),
            (PressureDirection::Falling, "Falling over 24h")
        );
        assert_eq!(
            pressure_trend(0.5),
            (PressureDirection::Steady, "Steady over 24h")
        );
        assert_eq!(
            pressure_trend(-0.5),
            (PressureDirection::Steady, "Steady over 24h")
        );
    }
}
