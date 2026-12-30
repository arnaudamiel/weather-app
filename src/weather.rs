//! Standalone Open-Meteo API client, domain models, and formatting helpers.
//!
//! This module has **no GUI dependencies**, so you can copy it directly into a
//! CLI tool, TUI, server, or another desktop app. It uses:
//! - Open-Meteo Geocoding API (`https://geocoding-api.open-meteo.com/v1/search`)
//! - Open-Meteo Forecast API (`https://api.open-meteo.com/v1/forecast`)
//!
//! All measurements are stored internally in metric units (°C, km/h, mm) and
//! converted on display via [`UnitSystem`], so toggling units never triggers a
//! new network request.

use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

/// Display unit system applied when formatting weather measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitSystem {
    /// Celsius (°C), kilometres per hour (km/h), millimetres (mm), hectopascals (hPa).
    Metric,
    /// Fahrenheit (°F), miles per hour (mph), inches (in), millimetres of mercury (mmHg).
    Imperial,
}

impl UnitSystem {
    /// Formats a Celsius temperature rounded to the nearest whole degree with `°` only.
    pub fn format_temp(self, celsius: f64) -> String {
        match self {
            UnitSystem::Metric => format!("{:.0}°", celsius.round()),
            UnitSystem::Imperial => format!("{:.0}°", c_to_f(celsius).round()),
        }
    }

    /// Formats a Celsius temperature rounded to the nearest whole degree with `°C`/`°F`.
    pub fn format_temp_with_unit(self, celsius: f64) -> String {
        match self {
            UnitSystem::Metric => format!("{:.0}°C", celsius.round()),
            UnitSystem::Imperial => format!("{:.0}°F", c_to_f(celsius).round()),
        }
    }

    /// Converts a temperature from Celsius into the active unit system (useful for charts).
    pub fn convert_temp(self, celsius: f64) -> f64 {
        match self {
            UnitSystem::Metric => celsius,
            UnitSystem::Imperial => c_to_f(celsius),
        }
    }

    /// Formats a wind speed given in km/h as `km/h` (metric) or `mph` (imperial).
    pub fn format_wind(self, kmh: f64) -> String {
        match self {
            UnitSystem::Metric => format!("{:.0} km/h", kmh.round()),
            UnitSystem::Imperial => format!("{:.0} mph", (kmh * 0.621_371).round()),
        }
    }

    /// Formats a precipitation amount given in mm as `mm` (metric) or `in` (imperial).
    pub fn format_precip(self, mm: f64) -> String {
        match self {
            UnitSystem::Metric => format!("{:.1} mm", mm),
            UnitSystem::Imperial => format!("{:.2} in", mm / 25.4),
        }
    }

    /// Formats atmospheric pressure given in hPa as `hPa` (metric) or `mmHg` (imperial).
    pub fn format_pressure(self, hpa: f64) -> String {
        match self {
            UnitSystem::Metric => format!("{:.0} hPa", hpa.round()),
            UnitSystem::Imperial => format!("{:.0} mmHg", (hpa * 0.750_061_683).round()),
        }
    }
}

/// Converts degrees Celsius to degrees Fahrenheit.
pub fn c_to_f(c: f64) -> f64 {
    c * 9.0 / 5.0 + 32.0
}

/// High-level weather icon category derived from WMO weather interpretation codes.
///
/// Consumed by `icons::draw_weather_icon`, but also maps cleanly to sprite names
/// or SVG assets if you swap out the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherIcon {
    ClearDay,
    ClearNight,
    PartlyCloudyDay,
    PartlyCloudyNight,
    Cloudy,
    Fog,
    Drizzle,
    Rain,
    Snow,
    Thunderstorm,
}

/// Maps an Open-Meteo WMO weather interpretation code to a human-readable
/// condition label and a [`WeatherIcon`] category.
///
/// Reference: <https://open-meteo.com/en/docs#weathervariables>
pub fn describe_wmo(code: i32, is_day: bool) -> (&'static str, WeatherIcon) {
    match code {
        0 => (
            "Clear sky",
            if is_day {
                WeatherIcon::ClearDay
            } else {
                WeatherIcon::ClearNight
            },
        ),
        1 => (
            "Mainly clear",
            if is_day {
                WeatherIcon::ClearDay
            } else {
                WeatherIcon::ClearNight
            },
        ),
        2 => (
            "Partly cloudy",
            if is_day {
                WeatherIcon::PartlyCloudyDay
            } else {
                WeatherIcon::PartlyCloudyNight
            },
        ),
        3 => ("Overcast", WeatherIcon::Cloudy),
        45 => ("Fog", WeatherIcon::Fog),
        48 => ("Rime fog", WeatherIcon::Fog),
        51 => ("Light drizzle", WeatherIcon::Drizzle),
        53 => ("Moderate drizzle", WeatherIcon::Drizzle),
        55 => ("Dense drizzle", WeatherIcon::Drizzle),
        56 | 57 => ("Freezing drizzle", WeatherIcon::Drizzle),
        61 => ("Slight rain", WeatherIcon::Rain),
        63 => ("Moderate rain", WeatherIcon::Rain),
        65 => ("Heavy rain", WeatherIcon::Rain),
        66 | 67 => ("Freezing rain", WeatherIcon::Rain),
        71 => ("Slight snow", WeatherIcon::Snow),
        73 => ("Moderate snow", WeatherIcon::Snow),
        75 => ("Heavy snow", WeatherIcon::Snow),
        77 => ("Snow grains", WeatherIcon::Snow),
        80 => ("Light showers", WeatherIcon::Rain),
        81 => ("Moderate showers", WeatherIcon::Rain),
        82 => ("Violent showers", WeatherIcon::Rain),
        85 => ("Light snow showers", WeatherIcon::Snow),
        86 => ("Heavy snow showers", WeatherIcon::Snow),
        95 => ("Thunderstorm", WeatherIcon::Thunderstorm),
        96 | 99 => ("Thunderstorm w/ hail", WeatherIcon::Thunderstorm),
        _ => ("Unknown", WeatherIcon::Cloudy),
    }
}

/// Converts a wind bearing in degrees (`0..=360`) to an 8-point compass label.
///
/// Uses `rem_euclid(360.0)` so negative or out-of-range angles wrap safely,
/// then shifts by half a sector (`22.5°`) before rounding into 45° buckets.
pub fn wind_compass(degrees: f64) -> &'static str {
    let dirs = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let idx = ((degrees.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
    dirs[idx]
}

/// Extracts `HH:MM` from an Open-Meteo ISO-8601 local timestamp (`YYYY-MM-DDTHH:MM`).
pub fn format_time_hm(iso: &str) -> &str {
    iso.split('T').nth(1).unwrap_or(iso)
}

/// Extracts the hour (`0..=23`) from an Open-Meteo ISO-8601 local timestamp.
pub fn parse_hour(iso: &str) -> Option<u32> {
    let hm = iso.split('T').nth(1)?;
    let h = hm.split(':').next()?;
    h.parse::<u32>().ok()
}

/// Formats an ISO-8601 date prefix (`YYYY-MM-DD`) as `"29 Dec 2026"` without
/// requiring a date/timezone dependency such as `chrono` or `jiff`.
pub fn format_date_label(iso: &str) -> String {
    let date_part = iso.split('T').next().unwrap_or(iso);
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return date_part.to_string();
    };
    let month_name = match m {
        "01" => "Jan",
        "02" => "Feb",
        "03" => "Mar",
        "04" => "Apr",
        "05" => "May",
        "06" => "Jun",
        "07" => "Jul",
        "08" => "Aug",
        "09" => "Sep",
        "10" => "Oct",
        "11" => "Nov",
        "12" => "Dec",
        _ => return date_part.to_string(),
    };
    let day_num = d.trim_start_matches('0');
    let day_display = if day_num.is_empty() { "0" } else { day_num };
    format!("{day_display} {month_name} {y}")
}

/// A resolved geographical location returned by the Open-Meteo Geocoding API.
#[derive(Debug, Clone)]
pub struct Location {
    /// City or place name (e.g. `"London"`).
    pub name: String,
    /// First-level administrative region/state, if provided (e.g. `"England"`).
    pub admin1: Option<String>,
    /// Country name, if provided (e.g. `"United Kingdom"`).
    pub country: Option<String>,
    /// Latitude in decimal degrees.
    pub latitude: f64,
    /// Longitude in decimal degrees.
    pub longitude: f64,
}

impl Location {
    /// Built-in default location shown on initial launch before the user searches.
    pub fn default_london() -> Self {
        Self {
            name: "London".to_string(),
            admin1: Some("England".to_string()),
            country: Some("United Kingdom".to_string()),
            latitude: 51.50853,
            longitude: -0.12574,
        }
    }

    /// Formats `"Region, Country"`, omitting `admin1` when it duplicates `name`
    /// (common for city-states and some capitals like Singapore or Berlin).
    pub fn display_subtitle(&self) -> String {
        let mut parts = Vec::new();
        if let Some(admin) = self.admin1.as_deref()
            && !admin.is_empty()
            && admin != self.name
        {
            parts.push(admin);
        }
        if let Some(country) = self.country.as_deref()
            && !country.is_empty()
        {
            parts.push(country);
        }
        parts.join(", ")
    }

    /// Formats `"City, Region, Country"` (or just `"City"` if metadata is missing).
    pub fn display_full(&self) -> String {
        let sub = self.display_subtitle();
        if sub.is_empty() {
            self.name.clone()
        } else {
            format!("{}, {sub}", self.name)
        }
    }
}

/// Snapshot of current weather conditions at the location's local time.
#[derive(Debug, Clone)]
pub struct CurrentWeather {
    /// Local ISO-8601 observation timestamp returned by Open-Meteo.
    pub time: String,
    /// Air temperature at 2 m above ground (°C).
    pub temperature_c: f64,
    /// Apparent ("feels like") temperature (°C).
    pub feels_like_c: f64,
    /// Relative humidity (%).
    pub humidity_pct: f64,
    /// Atmospheric surface pressure (hPa).
    pub pressure_hpa: f64,
    /// Current precipitation rate (mm).
    pub precipitation_mm: f64,
    /// WMO weather interpretation code (see [`describe_wmo`]).
    pub weather_code: i32,
    /// Wind speed at 10 m above ground (km/h).
    pub wind_speed_kmh: f64,
    /// Meteorological wind direction in degrees (where the wind blows *from*).
    pub wind_direction_deg: f64,
    /// `true` during local daylight hours, `false` at night.
    pub is_day: bool,
}

/// One hourly forecast point from today or tomorrow.
#[derive(Debug, Clone)]
pub struct HourlyPoint {
    /// Local ISO-8601 timestamp for the hour (`YYYY-MM-DDTHH:MM`).
    pub time: String,
    /// Parsed hour (`0..=23`) cached for highlighting the current hour in the UI.
    pub hour: Option<u32>,
    /// Forecast air temperature (°C).
    pub temperature_c: f64,
    /// Forecast surface pressure (hPa), if available.
    pub pressure_hpa: Option<f64>,
    /// Forecast probability of precipitation (`0..=100`%).
    pub precip_probability_pct: f64,
    /// WMO weather interpretation code.
    pub weather_code: i32,
    /// `true` if this hour is during daylight.
    pub is_day: bool,
}

/// Aggregated summary metrics for the current day.
#[derive(Debug, Clone)]
pub struct DailySummary {
    /// Today's expected high temperature (°C).
    pub temp_max_c: f64,
    /// Today's expected low temperature (°C).
    pub temp_min_c: f64,
    /// Local sunrise time formatted as `HH:MM` (or `"--:--"` if missing).
    pub sunrise: String,
    /// Local sunset time formatted as `HH:MM` (or `"--:--"` if missing).
    pub sunset: String,
    /// Peak UV index expected today.
    pub uv_index_max: f64,
    /// Total expected precipitation for today (mm).
    pub precip_sum_mm: f64,
    /// Maximum hourly precipitation probability today (`0..=100`%).
    pub precip_probability_max_pct: f64,
}

/// Complete forecast bundle for today at a specific [`Location`].
#[derive(Debug, Clone)]
pub struct WeatherForecast {
    /// Location these measurements belong to.
    pub location: Location,
    /// Short timezone label returned by Open-Meteo (e.g. `"GMT"`, `"JST"`).
    pub timezone_abbr: String,
    /// Latest current observation.
    pub current: CurrentWeather,
    /// Daily highs, lows, sun times, UV, and precipitation totals.
    pub daily: DailySummary,
    /// Hourly forecast points for today and tomorrow when returned by the API.
    pub hourly: Vec<HourlyPoint>,
}

// --- Private Serde wire structs mirroring Open-Meteo's JSON shape ---
// Open-Meteo returns parallel arrays (e.g. `hourly.time[i]`, `hourly.temperature_2m[i]`)
// where individual elements can occasionally be `null`, hence `Vec<Option<T>>`.

/// Top-level response shape returned by the Open-Meteo Geocoding API.
#[derive(Deserialize)]
struct GeocodingResponse {
    /// Omitted by the API (rather than `[]`) when no locations match the query.
    results: Option<Vec<GeocodingEntry>>,
}

/// One matching place and its geographic metadata from the Geocoding API.
#[derive(Deserialize)]
struct GeocodingEntry {
    name: String,
    latitude: f64,
    longitude: f64,
    admin1: Option<String>,
    country: Option<String>,
}

/// Top-level Open-Meteo forecast response, grouped by observation period.
#[derive(Deserialize)]
struct ForecastResponse {
    timezone_abbreviation: Option<String>,
    current: RawCurrent,
    hourly: RawHourly,
    daily: RawDaily,
}

/// Raw current-condition fields as returned under the API's `current` key.
#[derive(Deserialize)]
struct RawCurrent {
    time: String,
    temperature_2m: f64,
    relative_humidity_2m: f64,
    apparent_temperature: f64,
    precipitation: f64,
    surface_pressure: f64,
    weather_code: i32,
    wind_speed_10m: f64,
    wind_direction_10m: f64,
    /// Open-Meteo encodes booleans as `1` (day) or `0` (night).
    is_day: i32,
}

/// Hourly API series stored as parallel arrays aligned by index.
///
/// Values may be `null`; the parser handles missing entries when building
/// [`HourlyPoint`] values.
#[derive(Deserialize)]
struct RawHourly {
    time: Vec<String>,
    temperature_2m: Vec<Option<f64>>,
    #[serde(default)]
    surface_pressure: Vec<Option<f64>>,
    precipitation_probability: Vec<Option<f64>>,
    weather_code: Vec<Option<i32>>,
    is_day: Vec<Option<i32>>,
}

/// Daily summary series stored as parallel arrays aligned by day index.
#[derive(Deserialize)]
struct RawDaily {
    temperature_2m_max: Vec<Option<f64>>,
    temperature_2m_min: Vec<Option<f64>>,
    sunrise: Vec<String>,
    sunset: Vec<String>,
    uv_index_max: Vec<Option<f64>>,
    precipitation_sum: Vec<Option<f64>>,
    precipitation_probability_max: Vec<Option<f64>>,
}

/// Minimal RFC 3986 percent-encoder for UTF-8 query parameter values.
///
/// Avoids pulling in an extra crate for a single `?name=...` query parameter.
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds a reusable blocking HTTP [`Agent`] configured with `rustls` + `ring`.
///
/// `Agent` is cheap to clone and shares connection pools internally, so create
/// one at startup and clone it into background worker threads. The `ring`
/// provider is chosen deliberately over `aws-lc-rs` to avoid requiring
/// CMake/NASM when compiling on Windows.
pub fn build_agent() -> Agent {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .build();

    Agent::config_builder()
        .tls_config(tls_config)
        .timeout_global(Some(Duration::from_secs(12)))
        .user_agent("weather-app-rs/0.1")
        .build()
        .new_agent()
}

/// Searches the Open-Meteo Geocoding API for up to 6 matching locations.
///
/// Returns an empty `Vec` when the API responds successfully with no matches.
pub fn search_locations(agent: &Agent, query: &str) -> Result<Vec<Location>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("Please enter a city name.".to_string());
    }

    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=6&language=en&format=json",
        percent_encode(trimmed)
    );

    let mut response = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Network error searching locations: {e}"))?;

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading geocoding response: {e}"))?;

    parse_geocoding_json(&body)
}

/// Fetches today's forecast for `location` from the Open-Meteo Forecast API.
///
/// Passing `timezone=auto` instructs Open-Meteo to return all timestamps
/// (`current.time`, `hourly.time`, `daily.sunrise`, `daily.sunset`) already
/// converted to the destination's local timezone. Two forecast days are
/// requested so the UI can compare current pressure with the same hour tomorrow.
pub fn fetch_today_forecast(agent: &Agent, location: &Location) -> Result<WeatherForecast, String> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?\
         latitude={lat:.5}&longitude={lon:.5}&\
         current=temperature_2m,relative_humidity_2m,apparent_temperature,precipitation,surface_pressure,weather_code,wind_speed_10m,wind_direction_10m,is_day&\
         hourly=temperature_2m,surface_pressure,precipitation_probability,weather_code,is_day&\
         daily=weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,uv_index_max,precipitation_sum,precipitation_probability_max&\
         timezone=auto&forecast_days=2",
        lat = location.latitude,
        lon = location.longitude,
    );

    let mut response = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Network error fetching weather: {e}"))?;

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading forecast response: {e}"))?;

    parse_forecast_json(&body, location.clone())
}

/// Parses a raw Open-Meteo Geocoding JSON body into a list of [`Location`]s.
///
/// Separated from [`search_locations`] so it can be unit-tested offline.
pub fn parse_geocoding_json(json: &str) -> Result<Vec<Location>, String> {
    let parsed: GeocodingResponse =
        serde_json::from_str(json).map_err(|e| format!("Invalid geocoding JSON: {e}"))?;

    Ok(parsed
        .results
        .unwrap_or_default()
        .into_iter()
        .map(|entry| Location {
            name: entry.name,
            admin1: entry.admin1,
            country: entry.country,
            latitude: entry.latitude,
            longitude: entry.longitude,
        })
        .collect())
}

/// Parses a raw Open-Meteo Forecast JSON body into a [`WeatherForecast`].
///
/// Missing or `null` array entries fall back to sensible defaults (such as the
/// current temperature or `0.0`) rather than failing the whole forecast.
/// Separated from [`fetch_today_forecast`] so it can be unit-tested offline.
pub fn parse_forecast_json(json: &str, location: Location) -> Result<WeatherForecast, String> {
    let parsed: ForecastResponse =
        serde_json::from_str(json).map_err(|e| format!("Invalid forecast JSON: {e}"))?;

    let current = CurrentWeather {
        time: parsed.current.time,
        temperature_c: parsed.current.temperature_2m,
        feels_like_c: parsed.current.apparent_temperature,
        humidity_pct: parsed.current.relative_humidity_2m,
        pressure_hpa: parsed.current.surface_pressure,
        precipitation_mm: parsed.current.precipitation,
        weather_code: parsed.current.weather_code,
        wind_speed_kmh: parsed.current.wind_speed_10m,
        wind_direction_deg: parsed.current.wind_direction_10m,
        is_day: parsed.current.is_day != 0,
    };

    let daily = DailySummary {
        temp_max_c: parsed
            .daily
            .temperature_2m_max
            .first()
            .copied()
            .flatten()
            .unwrap_or(current.temperature_c),
        temp_min_c: parsed
            .daily
            .temperature_2m_min
            .first()
            .copied()
            .flatten()
            .unwrap_or(current.temperature_c),
        sunrise: parsed
            .daily
            .sunrise
            .first()
            .map(|s| format_time_hm(s).to_string())
            .unwrap_or_else(|| "--:--".to_string()),
        sunset: parsed
            .daily
            .sunset
            .first()
            .map(|s| format_time_hm(s).to_string())
            .unwrap_or_else(|| "--:--".to_string()),
        uv_index_max: parsed
            .daily
            .uv_index_max
            .first()
            .copied()
            .flatten()
            .unwrap_or(0.0),
        precip_sum_mm: parsed
            .daily
            .precipitation_sum
            .first()
            .copied()
            .flatten()
            .unwrap_or(0.0),
        precip_probability_max_pct: parsed
            .daily
            .precipitation_probability_max
            .first()
            .copied()
            .flatten()
            .unwrap_or(0.0),
    };

    // Zip Open-Meteo's parallel hourly arrays into strongly typed records.
    let count = parsed.hourly.time.len();
    let mut hourly = Vec::with_capacity(count);
    for i in 0..count {
        let time = parsed.hourly.time[i].clone();
        let hour = parse_hour(&time);
        let temperature_c = parsed
            .hourly
            .temperature_2m
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(current.temperature_c);
        let pressure_hpa = parsed.hourly.surface_pressure.get(i).copied().flatten();
        let precip_probability_pct = parsed
            .hourly
            .precipitation_probability
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(0.0);
        let weather_code = parsed
            .hourly
            .weather_code
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(current.weather_code);
        let is_day = parsed
            .hourly
            .is_day
            .get(i)
            .copied()
            .flatten()
            .map(|v| v != 0)
            .unwrap_or(true);

        hourly.push(HourlyPoint {
            time,
            hour,
            temperature_c,
            pressure_hpa,
            precip_probability_pct,
            weather_code,
            is_day,
        });
    }

    Ok(WeatherForecast {
        location,
        timezone_abbr: parsed.timezone_abbreviation.unwrap_or_default(),
        current,
        daily,
        hourly,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_percent_encode() {
        assert_eq!(percent_encode("New York"), "New%20York");
        assert_eq!(percent_encode("São Paulo"), "S%C3%A3o%20Paulo");
        assert_eq!(percent_encode("London-UK_1"), "London-UK_1");
    }

    #[test]
    fn test_unit_conversions() {
        assert!((c_to_f(0.0) - 32.0).abs() < 1e-6);
        assert!((c_to_f(100.0) - 212.0).abs() < 1e-6);
        assert_eq!(UnitSystem::Metric.format_temp_with_unit(21.4), "21°C");
        assert_eq!(UnitSystem::Imperial.format_temp_with_unit(0.0), "32°F");
        assert_eq!(UnitSystem::Metric.format_wind(18.2), "18 km/h");
        assert_eq!(UnitSystem::Imperial.format_wind(16.0934), "10 mph");
        assert_eq!(UnitSystem::Metric.format_pressure(1013.25), "1013 hPa");
        assert_eq!(UnitSystem::Imperial.format_pressure(1013.25), "760 mmHg");
    }

    #[test]
    fn test_wind_compass() {
        assert_eq!(wind_compass(0.0), "N");
        assert_eq!(wind_compass(45.0), "NE");
        assert_eq!(wind_compass(90.0), "E");
        assert_eq!(wind_compass(225.0), "SW");
        assert_eq!(wind_compass(359.0), "N");
    }

    #[test]
    fn test_date_and_time_formatting() {
        assert_eq!(format_time_hm("2026-12-29T09:45"), "09:45");
        assert_eq!(parse_hour("2026-12-29T09:45"), Some(9));
        assert_eq!(format_date_label("2026-12-29T09:45"), "29 Dec 2026");
        assert_eq!(format_date_label("2026-01-05T00:00"), "5 Jan 2026");
    }

    #[test]
    fn test_parse_geocoding_json() {
        let sample = r#"{
            "results": [
                {
                    "name": "Edinburgh",
                    "latitude": 55.95206,
                    "longitude": -3.19648,
                    "admin1": "Scotland",
                    "country": "United Kingdom"
                }
            ]
        }"#;
        let locs = parse_geocoding_json(sample).unwrap();
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].name, "Edinburgh");
        assert_eq!(locs[0].display_subtitle(), "Scotland, United Kingdom");

        // Open-Meteo omits the `results` field entirely when nothing matches.
        let empty = r#"{"generationtime_ms": 0.4}"#;
        assert!(parse_geocoding_json(empty).unwrap().is_empty());
    }

    #[test]
    fn test_parse_forecast_json() {
        let sample = r#"{
            "timezone_abbreviation": "GMT",
            "current": {
                "time": "2026-12-29T09:30",
                "temperature_2m": 7.4,
                "relative_humidity_2m": 82,
                "apparent_temperature": 4.9,
                "precipitation": 0.2,
                "surface_pressure": 1013.2,
                "weather_code": 61,
                "wind_speed_10m": 16.5,
                "wind_direction_10m": 240,
                "is_day": 1
            },
            "hourly": {
                "time": ["2026-12-29T08:00", "2026-12-29T09:00"],
                "temperature_2m": [6.8, 7.4],
                "surface_pressure": [1012.8, 1013.4],
                "precipitation_probability": [40, 65],
                "weather_code": [3, 61],
                "is_day": [1, 1]
            },
            "daily": {
                "temperature_2m_max": [9.5],
                "temperature_2m_min": [4.2],
                "sunrise": ["2026-12-29T08:06"],
                "sunset": ["2026-12-29T15:59"],
                "uv_index_max": [0.8],
                "precipitation_sum": [3.4],
                "precipitation_probability_max": [75]
            }
        }"#;

        let forecast = parse_forecast_json(sample, Location::default_london()).unwrap();
        assert_eq!(forecast.timezone_abbr, "GMT");
        assert_eq!(forecast.current.weather_code, 61);
        assert!((forecast.current.pressure_hpa - 1013.2).abs() < 1e-6);
        assert_eq!(forecast.hourly.len(), 2);
        assert_eq!(forecast.hourly[1].hour, Some(9));
        assert_eq!(forecast.hourly[1].pressure_hpa, Some(1013.4));
        assert_eq!(forecast.daily.sunrise, "08:06");
        assert_eq!(forecast.daily.sunset, "15:59");
        assert!((forecast.daily.temp_max_c - 9.5).abs() < 1e-6);
    }

    #[test]
    fn test_describe_wmo() {
        let (label, icon) = describe_wmo(0, true);
        assert_eq!(label, "Clear sky");
        assert_eq!(icon, WeatherIcon::ClearDay);

        let (_, night_icon) = describe_wmo(0, false);
        assert_eq!(night_icon, WeatherIcon::ClearNight);

        let (thunder, t_icon) = describe_wmo(95, true);
        assert_eq!(thunder, "Thunderstorm");
        assert_eq!(t_icon, WeatherIcon::Thunderstorm);
    }
}
