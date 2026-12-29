//! Latvian Environment, Geology and Meteorology Centre (LVĢMC).
//!
//! Data comes from Latvia's open-data portal (`data.gov.lv`, **CC0-1.0**):
//! station list + hourly observations (1.5 MB CSV) and per-city daily
//! forecasts via the CKAN Datastore API (so we avoid the 70 MB full CSV);
//! the hourly chart comes from Open-Meteo. Warnings and polygons come from
//! the shared MeteoAlarm Latvia feed; ERA5 history comes from Open-Meteo.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, DailyForecast, WeatherResponse, WeatherSource,
};
use crate::provider::{ProviderId, cached_get_bytes, to_local_rfc3339};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration as StdDuration;

const STATIONS_URL: &str = "https://data.gov.lv/dati/dataset/40d80be5-0c09-47c4-80f3-fad4bec19f33/resource/c32c7afd-0d05-44fd-8b24-1de85b4bf11d/download/meteo_stacijas.csv";
const OBS_URL: &str = "https://data.gov.lv/dati/dataset/40d80be5-0c09-47c4-80f3-fad4bec19f33/resource/17460efb-ae99-4d1d-8144-1068f184b05f/download/meteo_operativie_dati.csv";
const CITIES_URL: &str = "https://data.gov.lv/dati/dataset/01519599-fd66-4d60-8735-51b1c294c417/resource/f692fae6-99cd-4bee-95ec-f158a595873a/download/cities.csv";
const DATASTORE_URL: &str = "https://data.gov.lv/api/3/action/datastore_search";
const FC_DAILY_RES: &str = "4b8172da-9ea3-4206-81fe-d7023a6a1f78";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
struct GeoRow {
    id: String,
    name: String,
    lat: f64,
    lon: f64,
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes && ch == '"' {
            if chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ',' && !in_quotes {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn parse_geo_csv(csv: &str, columns: [&str; 4]) -> Vec<GeoRow> {
    let [id_col, name_col, lat_col, lon_col] = columns;
    let csv = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    let mut lines = csv.lines();
    let Some(header) = lines.next().map(split_csv_line) else { return Vec::new() };
    let col = |name: &str| header.iter().position(|h| h == name);
    let (Some(i_id), Some(i_name), Some(i_lat), Some(i_lon)) =
        (col(id_col), col(name_col), col(lat_col), col(lon_col))
    else {
        return Vec::new();
    };
    lines
        .filter_map(|line| {
            let cols = split_csv_line(line);
            let lat = cols.get(i_lat)?.parse::<f64>().ok()?;
            let lon = cols.get(i_lon)?.parse::<f64>().ok()?;
            let id = cols.get(i_id)?.clone();
            let name = cols.get(i_name)?.clone();
            if id.is_empty() || !lat.is_finite() || !lon.is_finite() {
                return None;
            }
            Some(GeoRow { id, name, lat, lon })
        })
        .collect()
}

fn parse_stations(csv: &str) -> Vec<GeoRow> {
    parse_geo_csv(csv, ["STATION_ID", "NAME", "GEOGR2", "GEOGR1"])
}

fn parse_cities(csv: &str) -> Vec<GeoRow> {
    parse_geo_csv(csv, ["CITY_ID", "NOSAUKUMS", "LAT", "LON"])
}

fn nearest(rows: &[GeoRow], lat: f64, lon: f64, max_km: f64) -> Option<GeoRow> {
    rows.iter()
        .map(|r| (crate::pollen::distance_km(lat, lon, r.lat, r.lon), r))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= max_km)
        .map(|(_, r)| r.clone())
}

fn parse_obs_all(csv: &str) -> HashMap<String, BTreeMap<String, HashMap<String, f64>>> {
    let csv = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else { return HashMap::new() };
    let mut out: HashMap<String, BTreeMap<String, HashMap<String, f64>>> = HashMap::new();
    for line in lines {
        let cols = split_csv_line(line);
        if cols.len() < 4 {
            continue;
        }
        let Ok(val) = cols[3].parse::<f64>() else { continue };
        if !val.is_finite() {
            continue;
        }
        out.entry(cols[0].clone())
            .or_default()
            .entry(cols[2].clone())
            .or_default()
            .insert(cols[1].clone(), val);
    }
    out
}

fn latest_temp_obs(
    by_ts: &BTreeMap<String, HashMap<String, f64>>,
) -> Option<(String, HashMap<String, f64>)> {
    by_ts
        .iter()
        .rev()
        .find(|(_, m)| m.contains_key("HTDRY") || m.contains_key("TDRY"))
        .map(|(ts, m)| (ts.clone(), m.clone()))
}

/// LVĢMC station network markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let st_bytes = crate::provider::cached_get_bytes(
        STATIONS_URL,
        &[],
        BODY_LIMIT,
        StdDuration::from_secs(24 * 3600),
    )?;
    Ok(parse_stations(&String::from_utf8_lossy(&st_bytes))
        .into_iter()
        .map(|s| crate::stations::StationMarker {
            id: format!("lvgmc:{}", s.id),
            name: s.name,
            lat: s.lat,
            lon: s.lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["LV"],
    tz: TzRule::EuDst(120),
    base_credits: &[("LVĢMC / data.gov.lv (CC0-1.0)", "https://data.gov.lv")],
    forecast_days: 8,
    current: CurrentHandler::Native(super::lvgmc::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::lvgmc::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::lvgmc::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    station_markers: StationMarkersHandler::Bbox(super::lvgmc::station_markers_in_bbox),
    ..ProviderSpec::new(super::ProviderId::Lvgmc, "lvgmc", "LVĢMC (Latvia)")
};

#[cfg(test)]
fn parse_obs_for_station(csv: &str, station_id: &str) -> Option<(String, HashMap<String, f64>)> {
    let all = parse_obs_all(csv);
    all.get(station_id).and_then(latest_temp_obs)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let st_bytes = cached_get_bytes(STATIONS_URL, &[], BODY_LIMIT, StdDuration::from_secs(24 * 3600))?;
    let stations = parse_stations(&String::from_utf8_lossy(&st_bytes));
    let mut ordered: Vec<(f64, GeoRow)> = stations
        .into_iter()
        .map(|st| (crate::pollen::distance_km(lat, lon, st.lat, st.lon), st))
        .filter(|(d, _)| *d <= 120.0)
        .collect();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let obs_bytes = cached_get_bytes(OBS_URL, &[], BODY_LIMIT, StdDuration::from_secs(900))?;
    let obs_all = parse_obs_all(&String::from_utf8_lossy(&obs_bytes));
    for (_, st) in ordered.into_iter().take(10) {
        let Some((ts, vals)) = obs_all.get(&st.id).and_then(latest_temp_obs) else {
            continue;
        };
        let temp = vals.get("HTDRY").or_else(|| vals.get("TDRY")).copied();
        let precip = vals.get("HPRAB").copied();
        let wind_kmh = vals
            .get("HWNDS")
            .or_else(|| vals.get("WNS10"))
            .map(|v| v * 3.6);
        let gust_kmh = vals.get("HWSMX").or_else(|| vals.get("WPGST")).map(|v| v * 3.6);
        let humidity = vals.get("HRLH").or_else(|| vals.get("RLH")).copied();
        let pressure = vals.get("HPRSL").or_else(|| vals.get("PRSL")).copied();
        let wind_dir = vals.get("HWDAV").or_else(|| vals.get("WNDD10")).copied();
        let (condition, icon) = crate::provider::current_icon(temp, precip, None, None, lon);
        let iso = ts.replace('.', "-").replace(' ', "T") + "Z";
        return Ok(CurrentResponse {
            weather: CurrentWeather {
                timestamp: to_local_rfc3339(&iso, ProviderId::Lvgmc, lat, lon),
                source_id: None,
                temperature: temp,
                dew_point: crate::provider::dew_point_c(temp, humidity),
                relative_humidity: humidity,
                pressure_msl: pressure,
                visibility: None,
                cloud_cover: None,
                precipitation_60: precip,
                wind_speed_10: wind_kmh,
                wind_direction_10: wind_dir,
                wind_gust_speed_10: gust_kmh,
                condition,
                icon,
                sunshine_60: None,
                solar_60: None,
            },
            sources: vec![WeatherSource {
                id: 0,
                station_name: Some(st.name),
                height: None,
                distance: None,
            }],
            fallback: false,
        });
    }
    Err("no recent LVĢMC observation".to_string())
}

#[derive(Debug, Deserialize)]
struct DatastoreResp {
    #[serde(default)]
    result: DatastoreResult,
}

#[derive(Debug, Default, Deserialize)]
struct DatastoreResult {
    #[serde(default)]
    records: Vec<DatastoreRec>,
}

#[derive(Debug, Deserialize)]
struct DatastoreRec {
    #[serde(rename = "PARA_ID", default)]
    para_id: i64,
    #[serde(rename = "DATUMS", default)]
    datums: String,
    #[serde(rename = "VERTIBA", default)]
    vertiba: Option<f64>,
}

fn fetch_datastore(resource_id: &str, city_id: &str, limit: usize) -> ApiResult<Vec<DatastoreRec>> {
    if !crate::provider::valid_path_id(city_id) {
        return Err("invalid LVĢMC city id".to_string());
    }
    let filters = format!("{{\"CITY_ID\":\"{city_id}\"}}");
    let bytes = cached_get_bytes(
        DATASTORE_URL,
        &[
            ("resource_id", resource_id.to_string()),
            ("filters", filters),
            ("limit", limit.to_string()),
        ],
        BODY_LIMIT,
        StdDuration::from_secs(1800),
    )?;
    let resp: DatastoreResp =
        serde_json::from_slice(&bytes).map_err(|e| format!("LVĢMC datastore: {e}"))?;
    Ok(resp.result.records)
}

/// LVĢMC weather pictogram codes: 1xxx by day, 2xxx by night, with the second
/// digit selecting the group (1 clear/cloudy, 2 rain/sleet, 3 thunderstorm,
/// 4 mist, 5 rain, 6 snow).
fn lvgmc_symbol_icon(code: &str) -> (&'static str, &'static str) {
    let night = code.starts_with('2');
    let group = code.chars().nth(1).unwrap_or('1');
    let sub: String = code.chars().skip(2).collect();
    match group {
        '1' => match sub.as_str() {
            "01" => ("dry", if night { "clear-night" } else { "clear-day" }),
            "02" => ("dry", if night { "partly-cloudy-night" } else { "partly-cloudy-day" }),
            "03" | "04" | "05" => ("dry", "cloudy"),
            _ => ("dry", "cloudy"),
        },
        '2' => {
            if matches!(sub.as_str(), "07" | "08") {
                ("sleet", "sleet")
            } else {
                ("rain", "rain")
            }
        }
        '3' => ("thunderstorm", "thunderstorm"),
        '4' => {
            if matches!(sub.as_str(), "12" | "13" | "14" | "16") {
                ("snow", "snow")
            } else if sub.as_str() == "15" {
                ("sleet", "sleet")
            } else {
                ("fog", "fog")
            }
        }
        '5' => ("rain", "rain"),
        '6' => ("snow", "snow"),
        _ => ("dry", "cloudy"),
    }
}

fn symbol_code(value: f64) -> Option<String> {
    value.is_finite().then(|| format!("{value:.0}"))
}

fn build_daily(recs: &[DatastoreRec]) -> Vec<DailyForecast> {
    let mut by_day: BTreeMap<String, HashMap<i64, f64>> = BTreeMap::new();
    for r in recs {
        if let (Some(date), Some(v)) = (r.datums.get(..10), r.vertiba.filter(|x| x.is_finite())) {
            by_day.entry(date.to_string()).or_default().insert(r.para_id, v);
        }
    }
    by_day
        .into_iter()
        .map(|(date, m)| {
            let symbol = m
                .get(&20)
                .or_else(|| m.get(&19))
                .or_else(|| m.get(&1))
                .and_then(|v| symbol_code(*v));
            let icon = symbol.map(|code| lvgmc_symbol_icon(&code).1.to_string());
            DailyForecast {
                date,
                tmin: m.get(&16).copied(),
                tmax: m.get(&15).copied(),
                precipitation: m.get(&17).copied(),
                precipitation_q10: None,
                precipitation_q90: None,
                sunshine_min: None,
                condition: icon
                    .as_deref()
                    .and_then(|icon| crate::provider::condition_from_icon(Some(icon))),
                icon,
            }
        })
        .collect()
}

fn merge_lvgmc_daily(
    mut resp: WeatherResponse,
    daily: Vec<DailyForecast>,
    lat: f64,
    lon: f64,
    now: chrono::DateTime<chrono::Utc>,
) -> WeatherResponse {
    if !daily.is_empty() {
        resp.daily = crate::provider::ensure_today_daily(daily, &resp.weather, lat, lon, now);
    }
    resp
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    // LVĢMC's CKAN datastore publishes only ~25 hourly points; the 48-hour
    // chart uses Open-Meteo hourly records and LVĢMC supplies the daily rows.
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    let daily = if let Ok(c_bytes) =
        cached_get_bytes(CITIES_URL, &[], BODY_LIMIT, StdDuration::from_secs(24 * 3600))
    {
        let cities = parse_cities(&String::from_utf8_lossy(&c_bytes));
        if let Some(city) = nearest(&cities, lat, lon, 60.0)
            .filter(|city| crate::provider::valid_path_id(&city.id))
            && let Ok(records) = fetch_datastore(FC_DAILY_RES, &city.id, 300)
        {
            build_daily(&records)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    Ok(merge_lvgmc_daily(resp, daily, lat, lon, chrono::Utc::now()))
}

pub fn history_day(lat: f64, lon: f64, day: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lv_csv_and_datastore() {
        let cities = parse_cities(
            "\u{feff}CITY_ID,NOSAUKUMS,LAT,LON,TIPS,PAGASTS_NOVADS\n\"P2184\",\"Lidosta \"\"Rīga\"\"\",\"56.923485\",\"23.972286\",\"ciems\",\"Mārupes pag.\"\n",
        );
        assert_eq!(cities.len(), 1);
        assert_eq!(cities[0].id, "P2184");
        assert_eq!(cities[0].name, "Lidosta \"Rīga\"");
        let stations = parse_stations(
            "STATION_ID,NAME,GEOGR2,GEOGR1\n\"RIAL99MS\",\"Rīga\",\"56.95\",\"24.10\"\n",
        );
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].id, "RIAL99MS");
        assert_eq!(stations[0].lat, 56.95);
        let obs = parse_obs_for_station(
            "STATION_ID,ABBREVIATION,DATETIME,VALUE\n\"RIAL99MS\",\"HTDRY\",\"2026.12.21 12:00:00\",\"3.3\"\n\"RIAL99MS\",\"HRLH\",\"2026.12.21 12:00:00\",\"96\"\n",
            "RIAL99MS",
        )
        .unwrap();
        assert_eq!(obs.0, "2026.12.21 12:00:00");
        assert_eq!(obs.1.get("HTDRY"), Some(&3.3));
        assert_eq!(obs.1.get("HRLH"), Some(&96.0));
        let recs = vec![
            DatastoreRec { para_id: 15, datums: "2026-12-22T00:00:00".into(), vertiba: Some(3.0) },
            DatastoreRec { para_id: 16, datums: "2026-12-22T00:00:00".into(), vertiba: Some(-1.0) },
            DatastoreRec { para_id: 20, datums: "2026-12-22T00:00:00".into(), vertiba: Some(1504.0) },
        ];
        let daily = build_daily(&recs);
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tmax, Some(3.0));
        assert_eq!(daily[0].tmin, Some(-1.0));
        assert_eq!(daily[0].icon.as_deref(), Some("rain"));
        assert_eq!(lvgmc_symbol_icon("2105").1, "cloudy");
        assert_eq!(lvgmc_symbol_icon("1101").1, "clear-day");
        assert_eq!(lvgmc_symbol_icon("2101").1, "clear-night");
    }

    #[test]
    fn empty_datastore_keeps_open_meteo_daily_rows() {
        let existing = crate::api::DailyForecast {
            date: "2026-12-21".into(),
            tmin: Some(1.0),
            tmax: Some(5.0),
            precipitation: None,
            precipitation_q10: None,
            precipitation_q90: None,
            sunshine_min: None,
            condition: None,
            icon: None,
        };
        let resp = WeatherResponse {
            weather: Vec::new(),
            daily: vec![existing],
            fallback: false,
            days4_10_open_meteo: false,
            hourly_open_meteo: true,
            confidence: Vec::new(),
            confidence_open_meteo: false,
        };
        let kept = merge_lvgmc_daily(resp, Vec::new(), 56.95, 24.11, chrono::Utc::now());
        assert_eq!(kept.daily.len(), 1);
        assert_eq!(kept.daily[0].date, "2026-12-21");
    }
}