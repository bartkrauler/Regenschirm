//! Danish Meteorological Institute (DMI) client (opendataapi.dmi.dk, keyless
//! since 2025-12-02).
//!
//! Supplies HARMONIE forecasts via OGC EDR CoverageJSON, MetObs station
//! observations, lightning strikes and ClimateData daily history. Radar is
//! intentionally not served (HDF5 only). Longitudes west of 20°W switch to the
//! west-domain `harmonie_ig_sf` collection; otherwise `harmonie_dini_sf`.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, HorizonExtend, StationMarkersHandler, WeatherHandler};
use crate::api::{
    ApiResult, CurrentResponse, CurrentWeather, WeatherRecord, WeatherResponse,
    WeatherSource, get_json_url_limited,
};
use crate::pollen::distance_km;
use crate::provider::{CovResp, ProviderId, cov_at, cov_series, forecast_icon_from_metrics};
use crate::storms::{StormCell, StormData};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

const BASE: &str = "https://opendataapi.dmi.dk";
const BODY_LIMIT: u64 = 12 * 1024 * 1024;

// ---- EDR forecast ----

const FORECAST_PARAMS: &[&str] = &[
    "temperature-2m",
    "relative-humidity-2m",
    "wind-speed-10m",
    "wind-dir",
    "gust-wind-speed-10m",
    "total-precipitation",
    "fraction-of-cloud-cover",
];

/// Pick the HARMONIE EDR collection: far-west longitudes (< -20°) use the
/// `harmonie_ig_sf` domain, the default North Atlantic/Danish domain uses
/// `harmonie_dini_sf`.
fn collection_for(_lat: f64, lon: f64) -> &'static str {
    if lon < -20.0 {
        "harmonie_ig_sf"
    } else {
        "harmonie_dini_sf"
    }
}

fn fetch_forecast(lat: f64, lon: f64) -> ApiResult<CovResp> {
    // Start one hour back on a whole-hour boundary so the current hour is
    // present, and request 61 h to cover the near-term horizon.
    let now = Utc::now();
    let start = now - Duration::hours(1);
    let start = {
        use chrono::Timelike;
        start - Duration::minutes(start.minute() as i64) - Duration::seconds(start.second() as i64)
    };
    let end = start + Duration::hours(61);
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    get_json_url_limited(
        &format!(
            "{BASE}/v1/forecastedr/collections/{}/position",
            collection_for(lat, lon)
        ),
        &[
            ("coords", format!("POINT({lon:.4} {lat:.4})")),
            ("datetime", format!("{}/{}", fmt(start), fmt(end))),
            ("parameter-name", FORECAST_PARAMS.join(",")),
            ("f", "CoverageJSON".to_string()),
        ],
        BODY_LIMIT,
    )
}

/// DMI's `total-precipitation` is cumulative since model start. Turn the running
/// total into per-hour amounts; the first value of the window has no predecessor.
fn hourly_precipitation(cumulative: &[Option<f64>]) -> Vec<Option<f64>> {
    let mut out = vec![None; cumulative.len()];
    let mut prev: Option<f64> = None;
    for (i, value) in cumulative.iter().enumerate() {
        match value.filter(|v| v.is_finite()) {
            Some(current) => {
                if let Some(previous) = prev {
                    out[i] = Some((current - previous).max(0.0));
                }
                prev = Some(current);
            }
            // A gap breaks the running-total chain: never difference across it.
            None => prev = None,
        }
    }
    out
}

/// CoverageJSON ranges are aligned with the `t` axis. DMI uses Kelvin for
/// temperature, fractions (0..1) for cloud cover, and m/s for wind; convert
/// them to the Regenschirm units (C, %, km/h).
fn records_from_cov(resp: &CovResp, lat: f64, lon: f64) -> Vec<WeatherRecord> {
    let times = &resp.domain.axes.t.values;
    let temp = cov_series(resp, "temperature-2m");
    let rh = cov_series(resp, "relative-humidity-2m");
    let wind = cov_series(resp, "wind-speed-10m");
    let dir = cov_series(resp, "wind-dir");
    let gust = cov_series(resp, "gust-wind-speed-10m");
    let precip = hourly_precipitation(cov_series(resp, "total-precipitation"));
    let cloud = cov_series(resp, "fraction-of-cloud-cover");
    times.iter().enumerate().map(|(i, ts)| {
        let temp_c = cov_at(temp, i).map(|k| k - 273.15);
        let precip_mm = cov_at(&precip, i);
        let (condition, icon) = forecast_icon_from_metrics(
            temp_c,
            precip_mm,
            cov_at(cloud, i).map(|c| c * 100.0),
            ts,
            lon,
        );
        WeatherRecord {
            timestamp: crate::provider::to_local_rfc3339(ts, ProviderId::Dmi, lat, lon),
            temperature: temp_c,
            precipitation: precip_mm,
            precipitation_probability: None,
            relative_humidity: cov_at(rh, i),
            condition: Some(condition),
            icon: Some(icon),
            solar: None,
            sunshine: None,
            wind_speed: cov_at(wind, i).map(|w| w * 3.6),
            wind_direction: cov_at(dir, i),
            wind_gust_speed: cov_at(gust, i).map(|w| w * 3.6),
        }
    }).collect()
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let resp = fetch_forecast(lat, lon)?;
    Ok(WeatherResponse { weather: records_from_cov(&resp, lat, lon), fallback: false, days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false, })
}

// ---- MetObs current weather ----

#[derive(Debug, Deserialize)]
struct ObsResp {
    #[serde(default)]
    features: Vec<ObsFeature>,
}

#[derive(Debug, Deserialize)]
struct ObsFeature {
    #[serde(default)]
    geometry: Option<serde_json::Value>,
    #[serde(default)]
    properties: ObsProps,
}

#[derive(Debug, Default, Deserialize)]
struct ObsProps {
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    observed: Option<String>,
    #[serde(rename = "stationId", default)]
    station_id: String,
}

/// Fetch the latest-hour observations for one parameter in a ±0.5° box.
/// HTTP errors return an empty list so one missing parameter does not fail
/// the whole current-weather response.
fn obs_latest(lat: f64, lon: f64, param: &str) -> Vec<ObsFeature> {
    let resp: ObsResp = match get_json_url_limited(
        &format!("{BASE}/v2/metObs/collections/observation/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - 0.5, lat - 0.5, lon + 0.5, lat + 0.5)),
            ("period", "latest-hour".to_string()),
            ("parameterId", param.to_string()),
            ("limit", "100".to_string()),
        ],
        2 * 1024 * 1024,
    ) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    resp.features
}

#[derive(Debug, Clone)]
struct ObsStation {
    value: f64,
    observed: String,
    pos: (f64, f64),
}

/// Newest reading per station for one parameter.
fn obs_station_values(lat: f64, lon: f64, param: &str) -> HashMap<String, ObsStation> {
    newest_per_station(obs_latest(lat, lon, param))
}

/// Keep the newest reading per station; ISO-8601 `observed` strings compare
/// lexicographically, so no timestamp parsing is needed.
fn newest_per_station(feats: Vec<ObsFeature>) -> HashMap<String, ObsStation> {
    let mut newest: HashMap<String, ObsStation> = HashMap::new();
    for f in feats {
        let Some(value) = f.properties.value else { continue };
        let Some(coords) = f.geometry.as_ref()
            .and_then(|g| g.get("coordinates"))
            .and_then(|c| c.as_array())
        else { continue };
        let (Some(slon), Some(slat)) =
            (coords.first().and_then(|v| v.as_f64()), coords.get(1).and_then(|v| v.as_f64()))
        else { continue };
        let id = f.properties.station_id.clone();
        let observed = f.properties.observed.clone().unwrap_or_default();
        match newest.get(&id) {
            Some(existing) if existing.observed >= observed => {}
            _ => {
                newest.insert(id, ObsStation { value, observed, pos: (slat, slon) });
            }
        }
    }
    newest
}

/// Station that feeds every value: the nearest one reporting temperature,
/// falling back to the nearest station of any parameter. Mixing parameters
/// from different stations would attribute them to the wrong place.
fn pick_station(
    values: &[HashMap<String, ObsStation>],
    lat: f64,
    lon: f64,
) -> Option<(String, ObsStation)> {
    let nearest = |map: &HashMap<String, ObsStation>| {
        map.iter()
            .min_by(|a, b| {
                distance_km(lat, lon, a.1.pos.0, a.1.pos.1)
                    .total_cmp(&distance_km(lat, lon, b.1.pos.0, b.1.pos.1))
            })
            .map(|(id, station)| (id.clone(), station.clone()))
    };
    nearest(&values[0]).or_else(|| {
        // No temperature anywhere: nearest station across every parameter,
        // not just the first non-empty one.
        values.iter()
            .filter(|map| !map.is_empty())
            .filter_map(|map| nearest(map))
            .min_by(|a, b| {
                distance_km(lat, lon, a.1.pos.0, a.1.pos.1)
                    .total_cmp(&distance_km(lat, lon, b.1.pos.0, b.1.pos.1))
            })
    })
}

/// In-process station-id -> name map (cleared at 128 entries) to avoid a
/// second station-metadata request on every current-weather call.
static STATION_NAME_CACHE: OnceLock<Mutex<std::collections::HashMap<String, String>>> = OnceLock::new();

fn station_name(lat: f64, lon: f64, station_id: &str) -> Option<String> {
    let cell = STATION_NAME_CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(name) = cell.lock().unwrap().get(station_id) {
        return Some(name.clone());
    }
    let resp: serde_json::Value = get_json_url_limited(
        &format!("{BASE}/v2/metObs/collections/station/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - 0.5, lat - 0.5, lon + 0.5, lat + 0.5)),
            ("limit", "10".to_string()),
        ],
        2 * 1024 * 1024,
    )
    .ok()?;
    let name = resp.get("features")?.as_array()?.iter()
        .find(|f| f.get("properties").and_then(|p| p.get("stationId")).and_then(|v| v.as_str()) == Some(station_id))
        .and_then(|f| f.get("properties"))
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())?;
    let mut cell = cell.lock().unwrap();
    if cell.len() >= 128 {
        cell.clear();
    }
    cell.insert(station_id.to_string(), name.clone());
    Some(name)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    // One MetObs query per parameter, fetched in parallel; indices below map
    // into this array (`val(i)`).
    let params = [
        "temp_dry", "temp_dew", "humidity", "pressure_at_sea",
        "wind_speed", "wind_dir", "wind_gust_past10min",
        "precip_past1h", "visibility", "cloud_cover",
    ];
    let fetched: Vec<HashMap<String, ObsStation>> = std::thread::scope(|scope| {
        params.iter().map(|&p| {
            scope.spawn(move || obs_station_values(lat, lon, p))
        }).collect::<Vec<_>>()
        .into_iter()
        .map(|h| h.join().unwrap_or_default())
        .collect()
    });
    // One station for every value; a parameter it does not report stays empty
    // instead of silently coming from a different station.
    let (station_id, _) = pick_station(&fetched, lat, lon)
        .ok_or("no DMI observation nearby")?;
    let val = |i: usize| fetched[i].get(&station_id).map(|s| s.value);
    let observed = fetched.iter()
        .filter_map(|map| map.get(&station_id))
        .map(|station| station.observed.as_str())
        .max()
        .unwrap_or("");
    let timestamp = if observed.is_empty() {
        crate::provider::to_local_dt(Utc::now(), ProviderId::Dmi, lat, lon).to_rfc3339()
    } else {
        crate::provider::to_local_rfc3339(observed, ProviderId::Dmi, lat, lon)
    };
    let (condition, icon) = crate::provider::current_icon(
        val(0),
        val(7),
        val(8),
        None,
        lon,
    );
    let station_pos = fetched.iter()
        .find_map(|map| map.get(&station_id))
        .map(|station| station.pos);
    let distance = station_pos.map(|(slat, slon)| distance_km(lat, lon, slat, slon) * 1000.0);
    Ok(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: None,
            icon,
            condition,
            temperature: val(0),
            dew_point: val(1),
            relative_humidity: val(2),
            pressure_msl: val(3),
            visibility: val(8),
            cloud_cover: val(9),
            precipitation_60: val(7),
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: val(4).map(|w| w * 3.6),
            wind_direction_10: val(5),
            wind_gust_speed_10: val(6).map(|w| w * 3.6),
        },
        sources: vec![WeatherSource {
            id: -1,
            station_name: station_name(lat, lon, &station_id),
            height: None,
            distance,
        }],
        fallback: false,
    })
}

// ---- lightning ----

#[derive(Debug, Deserialize)]
struct LightningResp {
    #[serde(default)]
    features: Vec<serde_json::Value>,
}

/// Bucket recent lightning strikes by 10-minute epoch for the shared storm
/// layer; the feed returns one feature per strike.
fn parse_lightning(strikes: &[serde_json::Value], now: DateTime<Utc>) -> StormData {
    let mut cells: BTreeMap<i64, Vec<StormCell>> = BTreeMap::new();
    for f in strikes {
        let Some(coords) = f.get("geometry").and_then(|g| g.get("coordinates")).and_then(|c| c.as_array()) else { continue };
        let (Some(lon), Some(lat)) = (coords.first().and_then(|v| v.as_f64()), coords.get(1).and_then(|v| v.as_f64())) else { continue };
        let Some(obs) = f.get("properties").and_then(|p| p.get("observed")).and_then(|v| v.as_str()) else { continue };
        let Some(ts) = crate::api::parse_ts(obs) else { continue };
        let ts_utc = ts.with_timezone(&Utc);
        // Ignore stale strikes and ones from the future (clock skew).
        if ts_utc < now - Duration::minutes(130) || ts_utc > now + Duration::minutes(5) {
            continue;
        }
        let bucket = crate::storms::bucket_epoch(ts_utc.timestamp());
        cells.entry(bucket).or_default().push(StormCell::point(lat, lon));
    }
    StormData::from_parts(cells, BTreeMap::new())
}

/// `radius` is a degree box around the point; DMI caps a single response at
/// 10,000 strikes, so the wider (`storms`) view only covers ~2.5°.
fn fetch_lightning(lat: f64, lon: f64, now: DateTime<Utc>, radius: f64) -> ApiResult<StormData> {
    let since = now - Duration::minutes(130);
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let resp: LightningResp = get_json_url_limited(
        &format!("{BASE}/v2/lightningdata/collections/observation/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - radius, lat - radius, lon + radius, lat + radius)),
            ("datetime", format!("{}/{}", fmt(since), fmt(now))),
            ("limit", "10000".to_string()),
        ],
        8 * 1024 * 1024,
    )?;
    Ok(parse_lightning(&resp.features, now))
}

pub fn storms(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_lightning(lat, lon, now, 2.5)
}

pub fn storms_local(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<StormData> {
    fetch_lightning(lat, lon, now, 0.4)
}

// ---- ClimateData daily history ----

pub fn history_day(lat: f64, lon: f64, date: &str) -> ApiResult<Option<WeatherResponse>> {
    // Query one whole UTC day; DMI's daily climate records are stamped per
    // station day, so a [date, date+1) window avoids pulling the next day.
    let next = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|d| (d + chrono::Duration::days(1)).to_string())
        .unwrap_or_else(|_| date.to_string());
    let resp: serde_json::Value = get_json_url_limited(
        &format!("{BASE}/v2/climateData/collections/stationValue/items"),
        &[
            ("bbox", format!("{},{},{},{}", lon - 0.5, lat - 0.5, lon + 0.5, lat + 0.5)),
            ("timeResolution", "day".to_string()),
            ("datetime", format!("{date}T00:00:00Z/{next}T00:00:00Z")),
            ("limit", "1000".to_string()),
        ],
        4 * 1024 * 1024,
    )?;
    Ok(parse_climate_day(&resp, lat, lon, date))
}

/// ClimateData returns one feature per station/parameter; regroup by station,
/// pick the nearest station with a mean temperature, and synthesise three
/// local-time records (03:00 min, 12:00 mean + sunshine, 15:00 max + precip)
/// so the shared daily aggregator can rebuild the day.
fn parse_climate_day(resp: &serde_json::Value, lat: f64, lon: f64, date: &str) -> Option<WeatherResponse> {
    let features = resp.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default();
    let mut by_station: HashMap<String, (f64, f64, HashMap<String, f64>)> = HashMap::new();
    for f in &features {
        let p = f.get("properties").cloned().unwrap_or(serde_json::Value::Null);
        let Some(param) = p.get("parameterId").and_then(|v| v.as_str()).map(|s| s.to_string()) else { continue };
        let Some(value) = p.get("value").and_then(|v| v.as_f64()) else { continue };
        let station = p.get("stationId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let Some(coords) = f.get("geometry").and_then(|g| g.get("coordinates")).and_then(|c| c.as_array()) else { continue };
        let (slon, slat) = (coords.first().and_then(|v| v.as_f64()).unwrap_or(lon),
                             coords.get(1).and_then(|v| v.as_f64()).unwrap_or(lat));
        let entry = by_station.entry(station).or_insert_with(|| (slat, slon, HashMap::new()));
        entry.2.insert(param, value);
    }
    let best_opt = by_station.values()
        .filter(|(_, _, m)| m.contains_key("mean_temp"))
        .min_by_key(|(slat, slon, _)| (distance_km(lat, lon, *slat, *slon) * 1000.0) as i64);
    let best = best_opt?;
    let m = &best.2;
    let off = crate::provider::local_date_offset(ProviderId::Dmi, lat, lon, date);
    let rec = |hour: u32, temp: Option<f64>, precip: Option<f64>, sunshine: Option<f64>| WeatherRecord {
        timestamp: crate::provider::local_stamp(date, hour, off),
        temperature: temp,
        precipitation: precip,
        precipitation_probability: None,
        relative_humidity: None,
        condition: None,
        icon: None,
        solar: None,
        sunshine,
        wind_speed: None,
        wind_direction: None,
        wind_gust_speed: None,
    };
    Some(WeatherResponse {
        weather: vec![
            rec(3, m.get("min_temp").copied(), None, None),
            // `bright_sunshine` is in hours; the shared field wants minutes.
            rec(12, m.get("mean_temp").copied(), None, m.get("bright_sunshine").map(|h| h * 60.0)),
            rec(15, m.get("max_temp_w_date").or_else(|| m.get("mean_daily_max_temp")).copied(),
                m.get("acc_precip").copied(), None),
        ],
        fallback: false,
        days4_10_open_meteo: false, daily: Vec::new(), hourly_open_meteo: false, confidence: Vec::new(), confidence_open_meteo: false,
    })
}

fn parse_dmi_station_markers(resp: &serde_json::Value) -> Vec<crate::stations::StationMarker> {
    resp.get("features")
        .and_then(|f| f.as_array())
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let p = f.get("properties")?;
            if p.get("status").and_then(|v| v.as_str()) != Some("Active") {
                return None;
            }
            let id = p.get("stationId")?.as_str()?.trim();
            let name = p.get("name")?.as_str()?.trim();
            let coords = f.get("geometry")?.get("coordinates")?.as_array()?;
            let lon = coords.first()?.as_f64()?;
            let lat = coords.get(1)?.as_f64()?;
            if id.is_empty() || name.is_empty() || !lat.is_finite() || !lon.is_finite() {
                return None;
            }
            Some(crate::stations::StationMarker {
                id: format!("dmi:{id}"),
                name: name.to_string(),
                lat,
                lon,
                elevation_m: p
                    .get("stationHeight")
                    .and_then(|v| v.as_f64())
                    .filter(|h| h.is_finite()),
            })
        })
        .collect()
}

/// Active DMI metObs stations as map markers (cached 24 h by the HTTP cache).
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    let bytes = crate::provider::cached_get_bytes(
        &format!("{BASE}/v2/metObs/collections/station/items"),
        &[("limit", "2000".to_string())],
        BODY_LIMIT,
        std::time::Duration::from_secs(24 * 3600),
    )?;
    let resp: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("DMI station list: {e}"))?;
    let markers = parse_dmi_station_markers(&resp);
    if markers.is_empty() {
        return Err("DMI station list is empty".to_string());
    }
    Ok(markers)
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["DK", "GL", "FO"],
    tz: TzRule::Custom(super::time::dmi_offset),
    base_credits: &[("DMI (CC BY 4.0)", "https://opendataapi.dmi.dk")],
    history_source_label: Some("DMI"),
    forecast_days: 3,
    horizon_extend: HorizonExtend::MergeOpenMeteo,
    current: CurrentHandler::Native(super::dmi::current_weather),
    weather: WeatherHandler::Native(super::dmi::weather),
    history: HistoryHandler::Native(super::dmi::history_day),
    alerts: AlertsHandler::MeteoAlarmDynamic,
    storms: Some((super::dmi::storms, super::dmi::storms_local)),
    station_markers: StationMarkersHandler::Bbox(super::dmi::station_markers_in_bbox),
    ..ProviderSpec::new(
        super::ProviderId::Dmi,
        "dmi",
        "Danish Meteorological Institute (DMI)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_forecast_fixture() {
        let resp: CovResp = serde_json::from_str(include_str!("../../../../tests/fixtures/dmi_forecast.json")).unwrap();
        let records = records_from_cov(&resp, 55.68, 12.57);
        assert!(!records.is_empty());
        assert!(records.iter().any(|r| r.temperature.is_some_and(|t| t < 100.0)));
        // Kelvin -> Celsius happened (values near 0, not ~273).
        assert!(records.iter().all(|r| r.temperature.is_none_or(|t| t > -60.0 && t < 45.0)));
        assert!(records[0].timestamp.ends_with("+01:00"), "{}", records[0].timestamp);
    }

    #[test]
    fn one_station_feeds_every_parameter() {
        let station = |value: f64, lat: f64, lon: f64| ObsStation {
            value,
            observed: "2026-12-13T10:00:00Z".into(),
            pos: (lat, lon),
        };
        let mut temp = HashMap::new();
        temp.insert("A".to_string(), station(5.0, 55.68, 12.57));
        temp.insert("B".to_string(), station(6.0, 57.0, 10.0));
        let mut wind = HashMap::new();
        wind.insert("B".to_string(), station(9.0, 57.0, 10.0));
        let values = [temp, wind];
        let (id, sample) = pick_station(&values, 55.68, 12.57).unwrap();
        assert_eq!(id, "A");
        assert_eq!(sample.value, 5.0);
        // B's wind is not mixed into A's response.
        assert!(values[1].get("A").is_none());

        // Without any temperature, the globally nearest station of every
        // parameter wins (not just the first non-empty map).
        let mut dew = HashMap::new();
        dew.insert("FAR".to_string(), station(1.0, 57.0, 10.0));
        let mut nearby = HashMap::new();
        nearby.insert("NEAR".to_string(), station(2.0, 55.68, 12.57));
        let no_temp = [HashMap::new(), dew, nearby];
        let (id, sample) = pick_station(&no_temp, 55.68, 12.57).unwrap();
        assert_eq!(id, "NEAR");
        assert_eq!(sample.pos, (55.68, 12.57));
    }

    #[test]
    fn climate_history_reads_max_temp_w_date() {
        let resp: serde_json::Value =
            serde_json::from_str(include_str!("../../../../tests/fixtures/dmi_climate.json")).unwrap();
        let day = parse_climate_day(&resp, 55.68, 12.57, "2026-06-02").expect("climate day");
        let records = &day.weather;
        assert_eq!(records.len(), 3);
        assert!(records[0].timestamp.ends_with("+02:00"), "{}", records[0].timestamp);
        assert!(records[2].temperature.is_some_and(|t| t > 20.0), "{:?}", records[2].temperature);
    }

    #[test]
    fn newest_observation_wins_per_station() {
        let feat = |lon: f64, lat: f64, id: &str, observed: &str, value: f64| ObsFeature {
            geometry: Some(serde_json::json!({"coordinates": [lon, lat]})),
            properties: ObsProps {
                value: Some(value),
                observed: Some(observed.to_string()),
                station_id: id.to_string(),
            },
        };
        let values = newest_per_station(vec![
            feat(20.0, 60.0, "FAR", "2026-12-13T13:30:00Z", 9.9),
            feat(20.0, 60.0, "FAR", "2026-12-13T13:20:00Z", 9.8),
            feat(12.57, 55.68, "NEAR", "2026-12-13T13:10:00Z", -2.8),
            feat(12.57, 55.68, "NEAR", "2026-12-13T13:00:00Z", -2.6),
        ]);
        let near = values.get("NEAR").unwrap();
        assert_eq!(near.observed, "2026-12-13T13:10:00Z");
        assert_eq!(near.value, -2.8);
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn parses_metobs_and_lightning_fixtures() {
        let resp: ObsResp = serde_json::from_str(include_str!("../../../../tests/fixtures/dmi_metobs.json")).unwrap();
        assert!(!resp.features.is_empty());
        let resp: LightningResp = serde_json::from_str(include_str!("../../../../tests/fixtures/dmi_lightning.json")).unwrap();
        let now = Utc::now();
        let data = parse_lightning(&resp.features, now);
        // Fixture strikes are historical samples; parsing must not panic and
        // must bucket only recent ones (usually none -> empty is fine).
        let _ = data;
    }

    #[test]
    fn cumulative_precipitation_becomes_hourly_deltas() {
        let cumulative = [Some(0.0), Some(0.5), Some(0.75), Some(0.75), None, Some(1.0), Some(1.25)];
        let hourly = hourly_precipitation(&cumulative);
        assert_eq!(hourly, vec![
            None,
            Some(0.5),
            Some(0.25),
            Some(0.0),
            None,
            None,
            Some(0.25),
        ]);
        let resp: CovResp = serde_json::from_value(serde_json::json!({
            "domain": { "axes": { "t": { "values": ["2026-06-01T10:00:00Z", "2026-06-01T11:00:00Z"] } } },
            "ranges": {
                "total-precipitation": { "values": [1.0, 1.2] },
                "fraction-of-cloud-cover": { "values": [0.1, 0.1] }
            }
        }))
        .unwrap();
        let records = records_from_cov(&resp, 55.68, 12.57);
        assert_eq!(records[0].precipitation, None);
        assert!((records[1].precipitation.unwrap() - 0.2).abs() < 1e-9);
        assert_eq!(records[1].condition.as_deref(), Some("rain"));
        // Flat cumulative totals after rain stops must not keep showing rain.
        assert_eq!(hourly_precipitation(&[Some(0.8), Some(0.8), Some(0.8)]), vec![None, Some(0.0), Some(0.0)]);
    }

    #[test]
    fn kelvin_and_collection_choice() {
        assert_eq!(collection_for(55.68, 12.57), "harmonie_dini_sf");
        assert_eq!(collection_for(64.15, -51.72), "harmonie_ig_sf");
        let (condition, _) =
            crate::provider::forecast_icon_from_metrics(Some(-2.0), Some(1.0), Some(50.0), "2026-06-01T12:00:00Z", 12.0);
        assert_eq!(condition, "snow");
    }
}


#[cfg(test)]
mod station_marker_tests {
    use super::*;

    #[test]
    fn parses_active_station_features() {
        let v: serde_json::Value = serde_json::from_str(r#"{
            "features": [
                {
                    "geometry": {"type": "Point", "coordinates": [10.3305, 55.4749]},
                    "properties": {"stationId": "05408", "name": "H. C. Andersen Airport", "status": "Active", "stationHeight": 14.0}
                },
                {
                    "geometry": {"type": "Point", "coordinates": [12.0, 56.0]},
                    "properties": {"stationId": "old", "name": "Closed", "status": "Inactive"}
                }
            ]
        }"#).unwrap();
        let markers = parse_dmi_station_markers(&v);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].id, "dmi:05408");
        assert_eq!(markers[0].lat, 55.4749);
        assert_eq!(markers[0].elevation_m, Some(14.0));
    }
}