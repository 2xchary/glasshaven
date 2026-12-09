//! Weather from Open-Meteo (free, no account or key). Only runs once a city
//! is set in %APPDATA%\Homebase\config.json; the city name is sent to
//! Open-Meteo's lookup service to find its coordinates.

use serde_json::Value;

use crate::http;
use crate::store::Config;

#[derive(Clone, Default)]
pub struct Weather {
    pub place: String,
    pub temp: f64,
    pub high: f64,
    pub low: f64,
    pub code: i64,
    pub is_day: bool,
    pub unit: &'static str,
}

pub enum WeatherState {
    NoCity,
    Loading,
    Failed,
    /// The main place, then the second place if one is set and was found.
    Ready(Weather, Option<Weather>),
}

pub fn fetch(config: &Config) -> WeatherState {
    let city = config.city.trim();
    if city.is_empty() {
        return WeatherState::NoCity;
    }
    let Some(main) = fetch_one(city, config) else { return WeatherState::Failed };
    let other = config.other_city.trim();
    let second = if other.is_empty() { None } else { fetch_one(other, config) };
    WeatherState::Ready(main, second)
}

/// "Portland, Oregon": looks up the town, preferring a match whose
/// state/region (or country) starts with the part after the comma.
fn find_place(query: &str) -> Option<(f64, f64, String)> {
    let mut parts = query.splitn(2, ',');
    let town = parts.next()?.trim();
    let region = parts.next().map(|r| r.trim().trim_end_matches('.').to_lowercase()).unwrap_or_default();
    let geo = http::get(
        "geocoding-api.open-meteo.com",
        &format!("/v1/search?count=20&language=en&format=json&name={}", http::url_encode(town)),
    )?;
    let geo: Value = serde_json::from_str(&geo).ok()?;
    let results = geo["results"].as_array()?;
    let matches = |p: &&Value| {
        region.is_empty()
            || ["admin1", "country", "country_code"]
                .iter()
                .any(|k| p[*k].as_str().map(|s| s.to_lowercase().starts_with(&region)).unwrap_or(false))
    };
    let place = results.iter().find(matches).or(results.first())?;
    Some((place["latitude"].as_f64()?, place["longitude"].as_f64()?, place["name"].as_str().unwrap_or(town).to_string()))
}

fn fetch_one(city: &str, config: &Config) -> Option<Weather> {
    let (lat, lon, name) = find_place(city)?;
    let celsius = config.units.eq_ignore_ascii_case("celsius");
    let path = format!(
        "/v1/forecast?latitude={lat:.3}&longitude={lon:.3}&current=temperature_2m,weather_code,is_day\
         &daily=temperature_2m_max,temperature_2m_min&forecast_days=1&timezone=auto&temperature_unit={}",
        if celsius { "celsius" } else { "fahrenheit" }
    );
    let body = http::get("api.open-meteo.com", &path)?;
    let v: Value = serde_json::from_str(&body).ok()?;
    let cur = &v["current"];
    Some(Weather {
        place: name,
        temp: cur["temperature_2m"].as_f64().unwrap_or(0.0),
        code: cur["weather_code"].as_i64().unwrap_or(0),
        is_day: cur["is_day"].as_i64().unwrap_or(1) == 1,
        high: v["daily"]["temperature_2m_max"][0].as_f64().unwrap_or(0.0),
        low: v["daily"]["temperature_2m_min"][0].as_f64().unwrap_or(0.0),
        unit: if celsius { "C" } else { "F" },
    })
}

/// Plain words for Open-Meteo's weather codes (WMO codes).
pub fn describe(code: i64) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=67 => "Rain",
        71..=77 => "Snow",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95..=99 => "Thunderstorm",
        _ => "",
    }
}
