//! Instituto Português do Mar e da Atmosfera (IPMA, Portugal).
//!
//! Supplies 5-day city daily forecasts and station observations from
//! `api.ipma.pt/open-data/` (keyless). Hourly charts and ERA5 history come
//! from Open-Meteo and are credited separately; warnings come from the
//! shared MeteoAlarm Portugal feed. Note: IPMA's terms of use allow free
//! personal/public non-commercial reuse with attribution (GPL-3.0 governs
//! Regenschirm's source code, not IPMA's remote data; commercial forks must
//! replace or disable this endpoint).

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherResponse, WeatherSource,
};
use crate::provider::{ProviderId, cached_get_bytes, finite_f64, to_local_rfc3339};
use chrono::Utc;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration as StdDuration;

const BASE: &str = "https://api.ipma.pt/open-data";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct LocationsResp {
    #[serde(default)]
    data: Vec<LocationEntry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocationEntry {
    global_id_local: i64,
    #[serde(default)]
    latitude: String,
    #[serde(default)]
    longitude: String,
}

#[derive(Debug, Deserialize)]
struct DailyResp {
    #[serde(default)]
    data: Vec<DailyItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DailyItem {
    #[serde(default)]
    forecast_date: String,
    #[serde(default)]
    t_min: Option<String>,
    #[serde(default)]
    t_max: Option<String>,
    #[serde(default)]
    id_weather_type: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct StationFeature {
    #[serde(default)]
    geometry: StationGeometry,
    #[serde(default)]
    properties: StationProps,
}

#[derive(Debug, Default, Deserialize)]
struct StationGeometry {
    #[serde(default)]
    coordinates: Vec<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationProps {
    #[serde(default)]
    id_estacao: i64,
    #[serde(default)]
    local_estacao: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObsItem {
    #[serde(default)]
    temperatura: Option<f64>,
    #[serde(default)]
    humidade: Option<f64>,
    #[serde(default)]
    pressao: Option<f64>,
    #[serde(rename = "intensidadeVentoKM", default)]
    intensidade_vento_km: Option<f64>,
    #[serde(default)]
    prec_acumulada: Option<f64>,
}

fn clean_opt(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x > -90.0)
}

fn weather_type_icon(code: i64) -> (&'static str, &'static str) {
    match code {
        1 => ("dry", "clear-day"),
        2 | 3 => ("dry", "partly-cloudy-day"),
        4 | 5 | 24 | 25 | 27 => ("dry", "cloudy"),
        6..=15 | 23 => ("rain", "rain"),
        16 | 17 | 26 => ("fog", "fog"),
        18 | 21 | 22 => ("snow", "snow"),
        19 | 20 | 28..=30 => ("thunderstorm", "thunderstorm"),
        _ => ("dry", "partly-cloudy-day"),
    }
}

fn load_locations() -> ApiResult<Vec<LocationEntry>> {
    let bytes = cached_get_bytes(
        &format!("{BASE}/distrits-islands.json"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(24 * 3600),
    )?;
    let resp: LocationsResp =
        serde_json::from_slice(&bytes).map_err(|e| format!("IPMA locations: {e}"))?;
    Ok(resp.data)
}

fn nearest_location(lat: f64, lon: f64) -> ApiResult<LocationEntry> {
    load_locations()?
        .into_iter()
        .filter_map(|loc| {
            let la = loc.latitude.parse::<f64>().ok()?;
            let lo = loc.longitude.parse::<f64>().ok()?;
            Some((crate::pollen::distance_km(lat, lon, la, lo), loc))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, loc)| loc)
        .ok_or_else(|| "no IPMA location match".to_string())
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let st_bytes = cached_get_bytes(
        &format!("{BASE}/observation/meteorology/stations/stations.json"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(24 * 3600),
    )?;
    let stations: Vec<StationFeature> =
        serde_json::from_slice(&st_bytes).map_err(|e| format!("IPMA stations: {e}"))?;
    let obs_bytes = cached_get_bytes(
        &format!("{BASE}/observation/meteorology/stations/observations.json"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(600),
    )?;
    let by_time: HashMap<String, HashMap<String, Option<ObsItem>>> =
        serde_json::from_slice(&obs_bytes).map_err(|e| format!("IPMA obs: {e}"))?;
    let (ts, map) = by_time
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0))
        .ok_or("IPMA observations empty")?;

    let mut ordered: Vec<(f64, String, String)> = stations
        .into_iter()
        .filter(|f| f.geometry.coordinates.len() >= 2 && f.properties.id_estacao > 0)
        .map(|f| {
            let d = crate::pollen::distance_km(
                lat,
                lon,
                f.geometry.coordinates[1],
                f.geometry.coordinates[0],
            );
            (d, f.properties.id_estacao.to_string(), f.properties.local_estacao)
        })
        .filter(|(d, _, _)| *d <= 120.0)
        .collect();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));

    for (_, id, name) in ordered.into_iter().take(10) {
        let Some(Some(obs)) = map.get(&id) else { continue };
        let temp = clean_opt(obs.temperatura);
        if temp.is_none() {
            continue;
        }
        let precip = clean_opt(obs.prec_acumulada);
        let (condition, icon) = crate::provider::current_icon(temp, precip, None, None, lon);
        return Ok(CurrentResponse {
            weather: CurrentWeather {
                timestamp: to_local_rfc3339(&format!("{ts}:00Z"), ProviderId::Ipma, lat, lon),
                source_id: None,
                temperature: temp,
                dew_point: None,
                relative_humidity: clean_opt(obs.humidade),
                pressure_msl: clean_opt(obs.pressao),
                visibility: None,
                cloud_cover: None,
                precipitation_60: precip,
                wind_speed_10: clean_opt(obs.intensidade_vento_km),
                wind_direction_10: None,
                wind_gust_speed_10: None,
                condition,
                icon,
                sunshine_60: None,
                solar_60: None,
            },
            sources: vec![WeatherSource {
                id: 0,
                station_name: Some(name),
                height: None,
                distance: None,
            }],
            fallback: false,
        });
    }
    Err("no recent IPMA station observation".to_string())
}

fn parse_daily(resp: DailyResp) -> Vec<DailyForecast> {
    resp.data
        .into_iter()
        .filter(|d| !d.forecast_date.is_empty())
        .map(|d| {
            let (cond, icon) = weather_type_icon(d.id_weather_type.unwrap_or(2));
            DailyForecast {
                date: d.forecast_date,
                tmin: d.t_min.as_deref().and_then(finite_f64),
                tmax: d.t_max.as_deref().and_then(finite_f64),
                precipitation: None,
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: None,
                condition: Some(cond.to_string()),
                icon: Some(icon.to_string()),
            }
        })
        .collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut om = crate::provider::open_meteo::weather(lat, lon)?;
    om.hourly_open_meteo = true;
    if let Ok(loc) = nearest_location(lat, lon) {
        let url = format!("{BASE}/forecast/meteorology/cities/daily/{}.json", loc.global_id_local);
        if let Ok(bytes) = cached_get_bytes(&url, &[], BODY_LIMIT, StdDuration::from_secs(1800)) {
            if let Ok(resp) = serde_json::from_slice::<DailyResp>(&bytes) {
                let daily = parse_daily(resp);
                if !daily.is_empty() {
                    let daily = crate::provider::ensure_today_daily(
                        daily,
                        &om.weather,
                        lat,
                        lon,
                        Utc::now(),
                    );
                    let (daily, _) =
                        crate::provider::append_aggregated_daily_tail(daily, &om.weather, 10);
                    om.daily = daily;
                }
            }
        }
    }
    Ok(om)
}

pub fn history_day(lat: f64, lon: f64, day: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, day)
}

fn load_station_features() -> ApiResult<Vec<StationFeature>> {
    let st_bytes = crate::provider::cached_get_bytes(
        &format!("{BASE}/observation/meteorology/stations/stations.json"),
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(24 * 3600),
    )?;
    serde_json::from_slice(&st_bytes).map_err(|e| format!("IPMA stations: {e}"))
}

/// IPMA observation stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(load_station_features()?
        .into_iter()
        .filter_map(|f| {
            if f.properties.id_estacao <= 0 || f.geometry.coordinates.len() < 2 {
                return None;
            }
            let lon = f.geometry.coordinates[0];
            let lat = f.geometry.coordinates[1];
            if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) {
                return None;
            }
            Some(crate::stations::StationMarker {
                id: format!("ipma:{}", f.properties.id_estacao),
                name: f.properties.local_estacao,
                lat,
                lon,
                elevation_m: None,
            })
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["PT"],
    tz: TzRule::Custom(super::time::ipma_offset),
    base_credits: &[(
        "IPMA (Portugal, non-commercial attribution)",
        "https://api.ipma.pt",
    )],
    forecast_days: 10,
    current: CurrentHandler::Native(super::ipma::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::ipma::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::ipma::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    station_markers: StationMarkersHandler::Bbox(super::ipma::station_markers_in_bbox),
    ..ProviderSpec::new(super::ProviderId::Ipma, "ipma", "IPMA (Portugal)")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_daily_forecast_and_filters_missing_obs() {
        let resp: DailyResp = serde_json::from_str(
            r#"{"data":[{"forecastDate":"2026-12-21","tMin":"10.9","tMax":"14.6","precipitaProb":"76.0","idWeatherType":7}]}"#,
        ).unwrap();
        let daily = parse_daily(resp);
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tmin, Some(10.9));
        assert_eq!(daily[0].tmax, Some(14.6));
        assert_eq!(daily[0].icon.as_deref(), Some("rain"));
        let broken: DailyResp = serde_json::from_str(
            r#"{"data":[{"forecastDate":"2026-12-21","tMin":"NaN","tMax":"14.6","idWeatherType":7}]}"#,
        ).unwrap();
        let daily = parse_daily(broken);
        assert_eq!(daily[0].tmin, None, "NaN is a missing value");
        assert_eq!(daily[0].tmax, Some(14.6));
        assert_eq!(clean_opt(Some(-99.0)), None);
        assert_eq!(clean_opt(Some(14.3)), Some(14.3));
    }

    #[test]
    fn parses_station_array_as_plain_json_list() {
        let stations: Vec<StationFeature> = serde_json::from_str(
            r#"[{"geometry":{"type":"Point","coordinates":[-7.821,37.033]},"type":"Feature","properties":{"idEstacao":1210881,"localEstacao":"Olhão, EPPO"}}]"#,
        ).unwrap();
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].geometry.coordinates, vec![-7.821, 37.033]);
        assert_eq!(stations[0].properties.local_estacao, "Olhão, EPPO");
    }
}