//! Open-Meteo client: the global fallback for every location without a
//! dedicated national provider. Canonical Regenschirm values throughout:
//! km/h wind, °C, hPa, mm, %, solar irradiance in kW/m² and sunshine in
//! minutes.
//!
//! `timezone=auto` makes Open-Meteo return local wall times without an
//! offset plus `utc_offset_seconds`; `stamp` rebuilds parseable RFC 3339
//! strings. The facade marks responses used as fallback via `MarkFallback`;
//! `weather_with_model` marks `hourly_open_meteo` for provider-by-design
//! hourly data (e.g. MeteoSwiss ICON-CH1).

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FloodHandler, HistoryHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    get_json_url_limited,
};
use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use serde::Deserialize;

const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const ARCHIVE_URL: &str = "https://archive-api.open-meteo.com/v1/archive";
const BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// WMO weather code -> canonical `(condition, icon)`. Codes without a
/// distinct night icon use the same icon at night; unknown codes become
/// `("dry", "cloudy")`.
pub fn wmo_to_condition_icon(code: i64, is_day: bool) -> (&'static str, &'static str) {
    let day = is_day;
    match code {
        0 => ("dry", if day { "clear-day" } else { "clear-night" }),
        1 | 2 => ("dry", if day { "partly-cloudy-day" } else { "partly-cloudy-night" }),
        3 => ("dry", "cloudy"),
        45 | 48 => ("fog", "fog"),
        51 | 53 | 55 | 56 | 57 => ("rain", "rain"),
        61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => ("rain", "rain"),
        71 | 73 | 75 | 77 | 85 | 86 => ("snow", "snow"),
        95 | 96 | 99 => ("thunderstorm", "thunderstorm"),
        _ => ("dry", "cloudy"),
    }
}

/// Raw Open-Meteo forecast/archive response. `serde(default)` lets a changed
/// upstream shape parse as an empty value, which `MarkFallback::is_empty_answer`
/// turns into a fallback trigger.
#[derive(Debug, Deserialize)]
struct ForecastResponse {
    /// Location's UTC offset in seconds; used to rebuild RFC 3339 stamps.
    #[serde(default)]
    utc_offset_seconds: Option<i64>,
    #[serde(default)]
    current: Option<FcCurrent>,
    #[serde(default)]
    hourly: Option<FcHourly>,
}

/// Current-condition block; every field is optional.
#[derive(Debug, Deserialize)]
struct FcCurrent {
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    temperature_2m: Option<f64>,
    #[serde(default)]
    relative_humidity_2m: Option<f64>,
    #[serde(default)]
    dew_point_2m: Option<f64>,
    #[serde(default)]
    weather_code: Option<i64>,
    #[serde(default)]
    cloud_cover: Option<f64>,
    #[serde(default)]
    pressure_msl: Option<f64>,
    #[serde(default)]
    wind_speed_10m: Option<f64>,
    #[serde(default)]
    wind_direction_10m: Option<f64>,
    #[serde(default)]
    wind_gusts_10m: Option<f64>,
    #[serde(default)]
    precipitation: Option<f64>,
    #[serde(default)]
    is_day: Option<i64>,
    #[serde(default)]
    shortwave_radiation: Option<f64>,
}

/// Hourly parallel arrays aligned by `time` index; missing values are `None`.
#[derive(Debug, Default, Deserialize)]
struct FcHourly {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    temperature_2m: Vec<Option<f64>>,
    #[serde(default)]
    relative_humidity_2m: Vec<Option<f64>>,
    #[serde(default)]
    precipitation: Vec<Option<f64>>,
    #[serde(default)]
    precipitation_probability: Vec<Option<f64>>,
    #[serde(default)]
    weather_code: Vec<Option<i64>>,
    #[serde(default)]
    wind_speed_10m: Vec<Option<f64>>,
    #[serde(default)]
    wind_direction_10m: Vec<Option<f64>>,
    #[serde(default)]
    wind_gusts_10m: Vec<Option<f64>>,
    #[serde(default)]
    shortwave_radiation: Vec<Option<f64>>,
    #[serde(default)]
    sunshine_duration: Vec<Option<f64>>,
    #[serde(default)]
    is_day: Vec<Option<i64>>,
}

/// Rebuild RFC 3339 from Open-Meteo's `timezone=auto` local wall time
/// (`YYYY-MM-DDTHH:MM[:SS]`) plus `utc_offset_seconds`; returns the raw
/// string if the offset or timestamp cannot be parsed.
pub(crate) fn stamp(naive: &str, offset_secs: i64) -> String {
    let Some(offset) = FixedOffset::east_opt(offset_secs as i32) else {
        return naive.to_string();
    };
    let Some(dt) = NaiveDateTime::parse_from_str(naive, "%Y-%m-%dT%H:%M").ok()
        .or_else(|| NaiveDateTime::parse_from_str(naive, "%Y-%m-%dT%H:%M:%S").ok())
    else {
        return naive.to_string();
    };
    dt.and_local_timezone(offset)
        .single()
        .map(|d: DateTime<FixedOffset>| d.to_rfc3339())
        .unwrap_or_else(|| naive.to_string())
}

/// Convert hourly parallel arrays into canonical records. Missing values stay
/// `None`; a missing weather code assumes 3 (overcast) and missing `is_day`
/// assumes day. Irradiance W/m² becomes kW/m² (`solar`), sunshine seconds
/// become minutes; wind is already km/h and precipitation mm.
fn hourly_records(resp: &ForecastResponse) -> Vec<WeatherRecord> {
    let Some(h) = &resp.hourly else { return Vec::new() };
    let get = |v: &[Option<f64>], i: usize| v.get(i).copied().flatten();
    h.time.iter().enumerate().map(|(i, t)| {
        let code = h.weather_code.get(i).copied().flatten().unwrap_or(3);
        let is_day = h.is_day.get(i).copied().flatten().unwrap_or(1) == 1;
        let (condition, icon) = wmo_to_condition_icon(code, is_day);
        WeatherRecord {
            timestamp: stamp(t, resp.utc_offset_seconds.unwrap_or(0)),
            temperature: get(&h.temperature_2m, i),
            precipitation: get(&h.precipitation, i),
            precipitation_probability: get(&h.precipitation_probability, i),
            relative_humidity: get(&h.relative_humidity_2m, i),
            condition: Some(condition.to_string()),
            icon: Some(icon.to_string()),
            solar: get(&h.shortwave_radiation, i).map(|w| w / 1000.0),
            sunshine: get(&h.sunshine_duration, i).map(|s| s / 60.0),
            wind_speed: get(&h.wind_speed_10m, i),
            wind_direction: get(&h.wind_direction_10m, i),
            wind_gust_speed: get(&h.wind_gusts_10m, i),
        }
    }).collect()
}

/// Reuse Open-Meteo's exact offset+DST for nearby local date lookups when the
/// response contains real forecast data.
fn record_observed_offset(lat: f64, lon: f64, resp: &ForecastResponse) {
    let Some(secs) = resp.utc_offset_seconds else { return };
    let has_data = resp.current.is_some()
        || resp.hourly.as_ref().is_some_and(|h| !h.time.is_empty());
    if !has_data {
        return;
    }
    let first_time = resp
        .hourly
        .as_ref()
        .and_then(|h| h.time.first())
        .or_else(|| resp.current.as_ref().and_then(|c| c.time.as_ref()));
    let observed_at = first_time
        .map(|t| stamp(t, secs))
        .and_then(|s| crate::api::parse_ts(&s))
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    super::time::record_observed_offset_at(lat, lon, secs, observed_at);
}

/// Default 10-day hourly forecast request parameters.
fn forecast_params(lat: f64, lon: f64) -> Vec<(&'static str, String)> {
    forecast_params_for(lat, lon, None, 10)
}

/// Hourly request parameters with an optional Open-Meteo model name and
/// horizon length; `timezone=auto` is always requested.
fn forecast_params_for(lat: f64, lon: f64, model: Option<&str>, days: u8) -> Vec<(&'static str, String)> {
    let mut params = vec![
        ("latitude", lat.to_string()),
        ("longitude", lon.to_string()),
        ("hourly", "temperature_2m,relative_humidity_2m,precipitation,precipitation_probability,weather_code,wind_speed_10m,wind_direction_10m,wind_gusts_10m,shortwave_radiation,sunshine_duration,is_day".to_string()),
        ("forecast_days", days.to_string()),
        ("timezone", "auto".to_string()),
    ];
    if let Some(model) = model {
        params.push(("models", model.to_string()));
    }
    params
}

/// Current conditions from Open-Meteo's `current=` block. Missing fields or
/// a missing block become `None`; the default icon is overcast.
pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let params = vec![
        ("latitude", lat.to_string()),
        ("longitude", lon.to_string()),
        ("current", "temperature_2m,relative_humidity_2m,dew_point_2m,weather_code,cloud_cover,pressure_msl,wind_speed_10m,wind_direction_10m,wind_gusts_10m,precipitation,is_day,shortwave_radiation".to_string()),
        ("timezone", "auto".to_string()),
    ];
    let resp: ForecastResponse = get_json_url_limited(FORECAST_URL, &params, BODY_LIMIT)?;
    record_observed_offset(lat, lon, &resp);
    let offset_secs = resp.utc_offset_seconds.unwrap_or(0);
    let c = resp.current.unwrap_or(FcCurrent {
        time: None, temperature_2m: None, relative_humidity_2m: None,
        dew_point_2m: None, weather_code: None, cloud_cover: None,
        pressure_msl: None, wind_speed_10m: None, wind_direction_10m: None,
        wind_gusts_10m: None, precipitation: None, is_day: None,
        shortwave_radiation: None,
    });
    let is_day = c.is_day.unwrap_or(1) == 1;
    let (condition, icon) = wmo_to_condition_icon(c.weather_code.unwrap_or(3), is_day);
    let ts = c.time.as_deref().map(|t| stamp(t, offset_secs))
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp: ts,
            source_id: None,
            icon: Some(icon.to_string()),
            condition: Some(condition.to_string()),
            temperature: c.temperature_2m,
            dew_point: c.dew_point_2m,
            relative_humidity: c.relative_humidity_2m,
            pressure_msl: c.pressure_msl,
            visibility: None,
            cloud_cover: c.cloud_cover,
            precipitation_60: c.precipitation,
            sunshine_60: None,
            solar_60: c.shortwave_radiation.map(|w| w / 1000.0),
            wind_speed_10: c.wind_speed_10m,
            wind_direction_10: c.wind_direction_10m,
            wind_gust_speed_10: c.wind_gusts_10m,
        },
        sources: Vec::new(),
        fallback: false,
    })
}

/// Ten-day hourly forecast without daily rows; used directly by the fallback
/// facade and as the horizon/hours source for other providers.
pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let resp: ForecastResponse = get_json_url_limited(FORECAST_URL, &forecast_params(lat, lon), BODY_LIMIT)?;
    record_observed_offset(lat, lon, &resp);
    Ok(WeatherResponse { weather: hourly_records(&resp), fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

/// Hourly forecast from one specific Open-Meteo model (e.g. MeteoSwiss
/// ICON-CH1 for Switzerland). Marks `hourly_open_meteo` so attribution
/// credits Open-Meteo even though the provider is national.
pub fn weather_with_model(lat: f64, lon: f64, model: &str, days: u8) -> ApiResult<WeatherResponse> {
    let resp: ForecastResponse = get_json_url_limited(
        FORECAST_URL, &forecast_params_for(lat, lon, Some(model), days), BODY_LIMIT,
    )?;
    record_observed_offset(lat, lon, &resp);
    Ok(WeatherResponse {
        weather: hourly_records(&resp), fallback: false, days4_10_open_meteo: false,
        daily: Vec::new(), hourly_open_meteo: true, confidence: Vec::new(), confidence_open_meteo: false,
    })
}

/// One calendar day (`YYYY-MM-DD`, already sliced by the facade) from the
/// ERA5 archive API; returns hourly records only.
pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    let params = vec![
        ("latitude", lat.to_string()),
        ("longitude", lon.to_string()),
        ("start_date", date.to_string()),
        ("end_date", date.to_string()),
        ("hourly", "temperature_2m,precipitation,weather_code,wind_speed_10m,wind_direction_10m,wind_gusts_10m,sunshine_duration,is_day".to_string()),
        ("timezone", "auto".to_string()),
    ];
    let resp: ForecastResponse = get_json_url_limited(ARCHIVE_URL, &params, BODY_LIMIT)?;
    let records = hourly_records(&resp);
    Ok(Some(WeatherResponse { weather: records, fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, }))
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    tz: TzRule::ProviderOwned,
    base_credits: &[("Open-Meteo (CC BY 4.0)", "https://open-meteo.com")],
    forecast_days: 10,
    current: CurrentHandler::OpenMeteoByDesign,
    history: HistoryHandler::OpenMeteoByDesign,
    alerts: AlertsHandler::GlobalFallback,
    flood: FloodHandler::SharedFloodDynamic,
    ..ProviderSpec::new(super::ProviderId::OpenMeteo, "openmeteo", "Open-Meteo")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmo_mapping_is_canonical() {
        assert_eq!(wmo_to_condition_icon(0, true), ("dry", "clear-day"));
        assert_eq!(wmo_to_condition_icon(0, false), ("dry", "clear-night"));
        assert_eq!(wmo_to_condition_icon(2, true), ("dry", "partly-cloudy-day"));
        assert_eq!(wmo_to_condition_icon(3, true), ("dry", "cloudy"));
        assert_eq!(wmo_to_condition_icon(48, true), ("fog", "fog"));
        assert_eq!(wmo_to_condition_icon(65, true), ("rain", "rain"));
        assert_eq!(wmo_to_condition_icon(75, true), ("snow", "snow"));
        assert_eq!(wmo_to_condition_icon(96, true), ("thunderstorm", "thunderstorm"));
        assert_eq!(wmo_to_condition_icon(999, true), ("dry", "cloudy"));
    }

    #[test]
    fn parses_forecast_fixture() {
        let r: ForecastResponse = serde_json::from_str(include_str!("../../../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        let recs = hourly_records(&r);
        assert_eq!(recs.len(), 3);
        assert!(recs[0].timestamp.contains('T'));
        assert!(recs.iter().any(|w| w.temperature.is_some()));
        assert!(recs.iter().all(|w| w.icon.as_deref().is_some_and(|i| !i.is_empty())));
        // sunshine_duration is seconds in Open-Meteo -> minutes here.
        if let Some(s) = recs.iter().find_map(|w| w.sunshine) {
            assert!(s < 24.0 * 60.0, "sunshine {s} looks like seconds");
        }
    }

    #[test]
    fn stamp_attaches_offset() {
        let s = stamp("2026-06-21T14:00", 7200);
        assert!(s.starts_with("2026-06-21T14:00:00"), "{s}");
        assert!(crate::api::parse_ts(&s).is_some(), "{s}");
    }
}