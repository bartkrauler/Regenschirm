//! IMGW-PIB (Poland) public data API.
//!
//! Supplies SYNOP station observations (coordinates come from the local
//! `SYNOP_STATIONS` table because the API omits them), county-list weather
//! warnings (TERYT prefixes, no polygons), and contextual hydrological gauge
//! readings shown only above the warning threshold. The hourly forecast is
//! Open-Meteo and credited separately.
//!
//! shortcut: IMGW warnings carry county TERYT codes, not polygons; warnings
//! are matched to the user's voivodeship (TERYT prefix) and shown list-only.
//! upgrade if a county polygon dataset is added.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, FloodHandler, StationMarkersHandler, WeatherHandler};
use crate::api::{Alert, AlertSource, AlertsResponse, ApiResult, CurrentResponse, CurrentWeather, WeatherResponse, WeatherSource};
use crate::flood::FloodReport;
use crate::provider::{ProviderId, valid_path_id};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SYNOP_URL: &str = "https://danepubliczne.imgw.pl/api/data/synop";
const WARNINGS_URL: &str = "https://danepubliczne.imgw.pl/api/data/warningsmeteo";
const HYDRO_URL: &str = "https://danepubliczne.imgw.pl/api/data/hydro";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
const META_TTL: Duration = Duration::from_secs(24 * 3600);

/// Synop station id -> (name, lat, lon). Coordinates are the station town
/// locations (OpenStreetMap, ODbL); the Synop API itself has no coordinates.
const SYNOP_STATIONS: &[(&str, &str, f64, f64)] = &[
    ("12295", "Białystok", 53.13, 23.16),
    ("12600", "Bielsko Biała", 49.82, 19.04),
    ("12235", "Chojnice", 53.7, 17.56),
    ("12550", "Częstochowa", 50.81, 19.12),
    ("12160", "Elbląg", 54.16, 19.4),
    ("12155", "Gdańsk", 54.43, 18.8),
    ("12300", "Gorzów", 52.73, 15.21),
    ("12135", "Hel", 54.62, 18.73),
    ("12500", "Jelenia Góra", 50.9, 15.73),
    ("12435", "Kalisz", 51.75, 18.08),
    ("12650", "Kasprowy Wierch", 49.23, 19.98),
    ("12560", "Katowice", 50.21, 19.01),
    ("12185", "Kętrzyn", 54.08, 21.38),
    ("12570", "Kielce", 50.85, 20.61),
    ("12520", "Kłodzko", 50.44, 16.66),
    ("12345", "Koło", 52.2, 18.64),
    ("12100", "Kołobrzeg", 54.18, 15.58),
    ("12105", "Koszalin", 54.21, 16.22),
    ("12488", "Kozienice", 51.58, 21.55),
    ("12566", "Kraków", 50.06, 19.94),
    ("12670", "Krosno", 49.69, 21.75),
    ("12415", "Legnica", 51.2, 16.17),
    ("12690", "Lesko", 49.47, 22.33),
    ("12418", "Leszno", 51.84, 16.57),
    ("12125", "Lębork", 54.53, 17.74),
    ("12495", "Lublin", 51.22, 22.55),
    ("12120", "Łeba", 54.76, 17.56),
    ("12465", "Łódź", 51.77, 19.46),
    ("12280", "Mikołajki", 53.8, 21.58),
    ("12270", "Mława", 53.11, 20.38),
    ("12660", "Nowy Sącz", 49.62, 20.69),
    ("12272", "Olsztyn", 53.78, 20.48),
    ("12530", "Opole", 50.68, 17.93),
    ("12285", "Ostrołęka", 53.08, 21.57),
    ("12230", "Piła", 53.15, 16.74),
    ("12360", "Płock", 52.54, 19.71),
    ("12330", "Poznań", 52.4, 16.92),
    ("12695", "Przemyśl", 49.78, 22.77),
    ("12540", "Racibórz", 50.09, 18.22),
    ("12210", "Resko", 53.77, 15.41),
    ("12580", "Rzeszów", 50.01, 22.02),
    ("12585", "Sandomierz", 50.68, 21.75),
    ("12385", "Siedlce", 52.16, 22.28),
    ("12310", "Słubice", 52.36, 14.57),
    ("12469", "Sulejów", 51.35, 19.89),
    ("12195", "Suwałki", 54.1, 22.93),
    ("12205", "Szczecin", 53.43, 14.59),
    ("12215", "Szczecinek", 53.71, 16.69),
    ("12510", "Śnieżka", 50.74, 15.74),
    ("12200", "Świnoujście", 53.83, 14.34),
    ("12575", "Tarnów", 50.03, 20.96),
    ("12399", "Terespol", 52.08, 23.62),
    ("12250", "Toruń", 53.01, 18.6),
    ("12115", "Ustka", 54.58, 16.86),
    ("12375", "Warszawa", 52.23, 21.07),
    ("12455", "Wieluń", 51.22, 18.57),
    ("12497", "Włodawa", 51.55, 23.55),
    ("12424", "Wrocław", 51.13, 16.98),
    ("12625", "Zakopane", 49.3, 19.95),
    ("12595", "Zamość", 50.72, 23.25),
    ("12400", "Zielona Góra", 51.94, 15.51),
];

fn vstr(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn vf64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => s.trim().replace(',', ".").parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(vstr).filter(|s| !s.is_empty())
}

fn field_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(vf64)
}

/// Attach the Polish local offset to a local wall-clock time.
fn local_stamp(naive: NaiveDateTime, lat: f64, lon: f64) -> String {
    let offset = crate::provider::local_offset(ProviderId::Imgw, lat, lon, naive.and_utc());
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| naive.and_utc().to_rfc3339())
}

fn parse_local_time(text: &str, lat: f64, lon: f64) -> Option<String> {
    let naive = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S").ok()?;
    Some(local_stamp(naive, lat, lon))
}

// ---- forecast: Open-Meteo, transparently credited ----

/// IMGW provides no hourly forecast; Open-Meteo is used by design.
pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut resp = crate::provider::open_meteo::weather(lat, lon)?;
    resp.hourly_open_meteo = true;
    Ok(resp)
}

// ---- Synop current weather ----

fn parse_synop_entry(entry: &Value, lat: f64, lon: f64, s_lat: f64, s_lon: f64) -> Option<CurrentResponse> {
    let name = field(entry, "stacja")?;
    let date = NaiveDate::parse_from_str(&field(entry, "data_pomiaru")?, "%Y-%m-%d").ok()?;
    let hour: u32 = field(entry, "godzina_pomiaru")?.parse().ok()?;
    // Clamp out-of-range measurement hours (e.g. "24") to 23:00.
    let naive = date.and_hms_opt(hour.min(23), 0, 0)?;
    let timestamp = local_stamp(naive, lat, lon);
    let temperature = field_f64(entry, "temperatura");
    let humidity = field_f64(entry, "wilgotnosc_wzgledna");
    let dew_point = super::dew_point_c(temperature, humidity);
    let precip_60 = field_f64(entry, "suma_opadu");
    // Synop does not publish a present-weather code; the accumulated hour
    // precipitation and temperature drive the icon.
    let (condition, icon) = crate::provider::current_icon(temperature, precip_60, None, None, lon);
    let dist_km = crate::pollen::distance_km(lat, lon, s_lat, s_lon);
    Some(CurrentResponse {
        weather: CurrentWeather {
            timestamp,
            source_id: Some(1),
            icon,
            condition,
            temperature,
            dew_point,
            relative_humidity: humidity,
            pressure_msl: field_f64(entry, "cisnienie"),
            visibility: None,
            cloud_cover: None,
            precipitation_60: precip_60,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: field_f64(entry, "predkosc_wiatru").map(|v| v * 3.6),
            wind_direction_10: field_f64(entry, "kierunek_wiatru"),
            wind_gust_speed_10: None,
        },
        sources: vec![WeatherSource {
            id: 1,
            station_name: Some(name),
            height: None,
            distance: Some(dist_km * 1000.0),
        }],
        fallback: false,
    })
}

/// The Synop payload has no coordinates, so join entries to `SYNOP_STATIONS`
/// by `id_stacji` and keep the nearest known station with a parseable entry.
fn current_from_synop(raw: &str, lat: f64, lon: f64) -> Option<CurrentResponse> {
    let list: Vec<Value> = serde_json::from_str(raw).ok()?;
    let mut best: Option<(f64, CurrentResponse)> = None;
    for (sid, _, s_lat, s_lon) in SYNOP_STATIONS {
        let Some(entry) = list.iter().find(|e| field(e, "id_stacji").as_deref() == Some(*sid)) else {
            continue;
        };
        let dist = crate::pollen::distance_km(lat, lon, *s_lat, *s_lon);
        if best.as_ref().is_some_and(|(d, _)| dist >= *d) {
            continue;
        }
        if let Some(resp) = parse_synop_entry(entry, lat, lon, *s_lat, *s_lon) {
            best = Some((dist, resp));
        }
    }
    best.map(|(_, resp)| resp)
}

pub fn current_weather(lat: f64, lon: f64) -> ApiResult<CurrentResponse> {
    let raw = crate::api::get_json_url_limited::<Value>(SYNOP_URL, &[], BODY_LIMIT)?;
    current_from_synop(&raw.to_string(), lat, lon)
        .ok_or_else(|| "no IMGW synop station near this place".to_string())
}

// ---- warnings (county TERYT lists, matched by voivodeship) ----

/// Find the voivodeship (2-digit TERYT prefix) containing the point using the
/// simplified `pl_divisions` polygons; when the point is outside them (or in a
/// simplified border gap), fall back to the nearest polygon centroid within
/// 200 km.
pub fn voivodeship_for(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    let divisions = crate::provider::geo_regions::pl_divisions();
    for region in divisions {
        if region.rings.iter().any(|ring| crate::storms::point_in_ring(lat, lon, ring)) {
            return Some((region.code.as_str(), region.name.as_str()));
        }
    }
    let mut best: Option<(f64, (&'static str, &'static str))> = None;
    for region in divisions {
        for ring in region.rings.iter() {
            if ring.is_empty() {
                continue;
            }
            let (mut slat, mut slon) = (0.0, 0.0);
            for &(la, lo) in ring.iter() {
                slat += la;
                slon += lo;
            }
            let n = ring.len() as f64;
            let d = crate::pollen::distance_km(lat, lon, slat / n, slon / n);
            if best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                best = Some((d, (region.code.as_str(), region.name.as_str())));
            }
        }
    }
    best.filter(|(d, _)| *d < 200.0).map(|(_, div)| div)
}

/// IMGW warning degree: 3 = extreme, 2 = severe, anything else = moderate.
fn severity_for(stopien: &str) -> &'static str {
    match stopien.trim() {
        "3" => "extreme",
        "2" => "severe",
        _ => "moderate",
    }
}

/// The first two digits of a TERYT code are the voivodeship; map the codes in
/// one warning row to unique voivodeship display names.
fn teryt_regions(teryt: &[String]) -> Vec<&'static str> {
    let divisions = crate::provider::geo_regions::pl_divisions();
    let mut out: Vec<&'static str> = Vec::new();
    for code in teryt {
        let prefix = code.get(..2).unwrap_or("");
        if let Some(region) = divisions.iter().find(|region| region.code == prefix) {
            if !out.contains(&region.name.as_str()) {
                out.push(region.name.as_str());
            }
        }
    }
    out
}

/// IMGW has no geometry: a warning applies when any of its TERYT codes starts
/// with the point's voivodeship prefix. Expired rows (`obowiazuje_do` in local
/// time) are dropped.
fn alerts_from_json(raw: &str, lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<AlertsResponse> {
    let Some((vcode, _)) = voivodeship_for(lat, lon) else {
        return Ok(AlertsResponse { alerts: Vec::new(), location: None, civil_failed: false, civil_fetched_at: None });
    };
    let list: Vec<Value> = serde_json::from_str(raw).map_err(|e| format!("parse failed: {e}"))?;
    let alerts = list
        .into_iter()
        .filter_map(|w| {
            let teryt: Vec<String> = w
                .get("teryt")
                .and_then(|t| t.as_array())
                .map(|arr| arr.iter().filter_map(vstr).collect())
                .unwrap_or_default();
            if !teryt.is_empty() && !teryt.iter().any(|t| t.starts_with(vcode)) {
                return None;
            }
            let expiry = field(&w, "obowiazuje_do").and_then(|t| parse_local_time(&t, lat, lon));
            if let Some(exp) = expiry.as_deref().and_then(crate::api::parse_ts) {
                if exp.with_timezone(&Utc) < now {
                    return None;
                }
            }
            let stopien = field(&w, "stopien").unwrap_or_default();
            let event = field(&w, "nazwa_zdarzenia").unwrap_or_default();
            let probability = field(&w, "prawdopodobienstwo");
            // Headlines are built in Polish because the feed is Polish-only;
            // the probability suffix is optional.
            let headline = if probability.is_some() {
                format!("{event} · stopień {stopien} · {}%", probability.unwrap_or_default())
            } else {
                format!("{event} · stopień {stopien}")
            };
            let mut description = field(&w, "tresc").unwrap_or_default();
            if let Some(comment) = field(&w, "komentarz") {
                if !description.is_empty() {
                    description.push_str("\n\n");
                }
                description.push_str(&comment);
            }
            let regions = teryt_regions(&teryt);
            let id = field(&w, "id").unwrap_or_default();
            let biuro = field(&w, "biuro");
            Some(Alert {
                id: crate::provider::fnv1a_id(&id),
                severity: Some(severity_for(&stopien).to_string()),
                onset: field(&w, "obowiazuje_od")
                    .and_then(|t| parse_local_time(&t, lat, lon))
                    .unwrap_or_default(),
                expires: expiry,
                event_de: None,
                event_en: (!event.is_empty()).then_some(event),
                headline_de: None,
                headline_en: Some(headline),
                description_de: None,
                description_en: (!description.is_empty()).then_some(description),
                instruction_de: None,
                instruction_en: None,
                source: AlertSource::Dwd,
                is_civil: Some(false),
                alert_source_label: Some("IMGW-PIB".to_string()),
                external_id: (!id.is_empty()).then_some(id),
                area_desc: (!regions.is_empty()).then(|| regions.join(", ")),
                sender_name: biuro,
                url: None,
                is_cancel: false,
                scope: crate::api::WarningScope::Commune,
            })
        })
        .collect();
    Ok(AlertsResponse { alerts, location: None, civil_failed: false, civil_fetched_at: None })
}

pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let raw = crate::api::get_json_url_limited::<Value>(WARNINGS_URL, &[], BODY_LIMIT)?;
    alerts_from_json(&raw.to_string(), lat, lon, Utc::now())
}

// ---- hydrological gauges (contextual river-level tile) ----

struct HydroStation {
    id: String,
    lat: f64,
    lon: f64,
}

/// Process-local cache of the hydrology gauge list (id + coordinates) for 24 h.
static HYDRO_STATIONS: OnceLock<Mutex<Option<(Instant, Vec<HydroStation>)>>> = OnceLock::new();

fn hydro_stations() -> ApiResult<Vec<HydroStation>> {
    let cell = HYDRO_STATIONS.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap().as_ref() {
        if at.elapsed() < META_TTL {
            return Ok(list.iter().map(|s| HydroStation { id: s.id.clone(), lat: s.lat, lon: s.lon }).collect());
        }
    }
    // The full list is roughly twice the size of the other IMGW payloads.
    let raw = crate::api::get_json_url_limited::<Value>(HYDRO_URL, &[], BODY_LIMIT * 2)?;
    let list: Vec<HydroStation> = raw
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let id = field(s, "id_stacji")?;
                    // The id is interpolated into `/hydro/id/{id}`; keep it path-safe.
                    if !valid_path_id(&id) {
                        return None;
                    }
                    Some(HydroStation {
                        id,
                        lat: field_f64(s, "lat")?,
                        lon: field_f64(s, "lon")?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() {
        return Err("no IMGW hydro stations".to_string());
    }
    *cell.lock().unwrap() = Some((
        Instant::now(),
        list.iter().map(|s| HydroStation { id: s.id.clone(), lat: s.lat, lon: s.lon }).collect(),
    ));
    Ok(list)
}

/// Contextual: only returns a report when the gauge has reached at least the
/// warning threshold (`stan_ostrzegawczy`).
fn parse_hydro_item(v: &Value, lat: f64, lon: f64) -> Option<FloodReport> {
    let level = field_f64(v, "stan_wody")?;
    let warning = field_f64(v, "stan_ostrzegawczy")?;
    if level < warning {
        return None;
    }
    let station = field(v, "stacja")?;
    let updated = field(v, "stan_wody_data_pomiaru")
        .and_then(|t| parse_local_time(&t, lat, lon))
        .unwrap_or_default();
    Some(FloodReport {
        station,
        water: field(v, "rzeka").unwrap_or_default(),
        level,
        unit: "cm".to_string(),
        updated,
    })
}

pub fn hydro_report(lat: f64, lon: f64) -> ApiResult<Option<FloodReport>> {
    let stations = hydro_stations()?;
    let Some(nearest) = stations
        .iter()
        .min_by(|a, b| {
            crate::pollen::distance_km(lat, lon, a.lat, a.lon)
                .total_cmp(&crate::pollen::distance_km(lat, lon, b.lat, b.lon))
        })
    else {
        return Ok(None);
    };
    let raw = crate::api::get_json_url_limited::<Value>(
        &format!("{HYDRO_URL}/id/{}", nearest.id),
        &[],
        BODY_LIMIT,
    )?;
    // The single-gauge endpoint wraps the record in an array; accept either shape.
    let item = raw.as_array().and_then(|a| a.first()).unwrap_or(&raw);
    Ok(parse_hydro_item(item, lat, lon))
}

/// IMGW synoptic stations as map markers.
pub fn station_markers_in_bbox(_north: f64, _south: f64, _west: f64, _east: f64) -> ApiResult<Vec<crate::stations::StationMarker>> {
    Ok(SYNOP_STATIONS
        .iter()
        .map(|&(id, name, lat, lon)| crate::stations::StationMarker {
            id: format!("imgw:{id}"),
            name: name.to_string(),
            lat,
            lon,
            elevation_m: None,
        })
        .collect())
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["PL"],
    tz: TzRule::EuDst(60),
    base_credits: &[("IMGW-PIB (open data)", "https://danepubliczne.imgw.pl")],
    forecast_days: 10,
    current: CurrentHandler::Native(super::imgw::current_weather),
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::imgw::weather),
    alerts: AlertsHandler::Native(super::imgw::alerts),
    flood: FloodHandler::Custom(super::imgw::hydro_report),
    station_markers: StationMarkersHandler::Bbox(super::imgw::station_markers_in_bbox),
    ..ProviderSpec::new(super::ProviderId::Imgw, "imgw", "IMGW-PIB")
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synop_nearest_station_and_units() {
        let raw = include_str!("../../../../tests/fixtures/imgw_synop.json");
        // Near Białystok -> Białystok station.
        let resp = current_from_synop(raw, 53.13, 23.16).expect("current");
        assert_eq!(resp.sources[0].station_name.as_deref(), Some("Białystok"));
        assert_eq!(resp.weather.temperature, Some(-1.4));
        assert_eq!(resp.weather.relative_humidity, Some(79.9));
        assert_eq!(resp.weather.wind_speed_10, Some(2.0 * 3.6));
        assert_eq!(resp.weather.wind_direction_10, Some(200.0));
        assert_eq!(resp.weather.pressure_msl, Some(1024.8));
        assert_eq!(resp.weather.precipitation_60, Some(0.01));
        assert!(resp.weather.timestamp.starts_with("2026-12-15T15:00:00+01:00"));
        // Near Bielsko-Biała -> the other station.
        let bielsko = current_from_synop(raw, 49.82, 19.04).expect("current");
        assert_eq!(bielsko.sources[0].station_name.as_deref(), Some("Bielsko Biała"));
        assert_eq!(bielsko.weather.temperature, Some(2.5));
    }

    #[test]
    fn warnings_match_the_voivodeship_and_expire() {
        assert_eq!(voivodeship_for(53.78, 20.48).map(|v| v.0), Some("28")); // Olsztyn
        assert_eq!(voivodeship_for(51.25, 22.57).map(|v| v.0), Some("06")); // Lublin
        assert_eq!(voivodeship_for(52.23, 21.01).map(|v| v.0), Some("14")); // Warsaw
        let raw = include_str!("../../../../tests/fixtures/imgw_warnings.json");
        let at = |s: &str| crate::api::parse_ts(s).unwrap().with_timezone(&Utc);
        // Olsztyn (warmińsko-mazurskie 28) gets the first warning (teryt 2861).
        let olstyn = alerts_from_json(raw, 53.78, 20.48, at("2026-12-15T14:00:00Z")).unwrap();
        assert_eq!(olstyn.alerts.len(), 1);
        let alert = &olstyn.alerts[0];
        assert_eq!(alert.severity.as_deref(), Some("moderate"));
        assert_eq!(alert.event_en.as_deref(), Some("Opady marznące"));
        assert!(alert.headline_en.as_deref().unwrap().contains("80%"));
        assert_eq!(alert.alert_source_label.as_deref(), Some("IMGW-PIB"));
        assert!(alert.area_desc.as_deref().unwrap().contains("warmińsko-mazurskie"));
        assert_eq!(alert.onset, "2026-12-15T15:00:00+01:00");
        // Lublin (lubelskie 06) gets the second warning.
        let lublin = alerts_from_json(raw, 51.25, 22.57, at("2026-12-15T14:00:00Z")).unwrap();
        assert_eq!(lublin.alerts.len(), 1);
        assert!(lublin.alerts[0].area_desc.as_deref().unwrap().contains("lubelskie"));
        // Gdańsk (pomorskie 22) is covered by neither warning.
        let gdansk = alerts_from_json(raw, 54.35, 18.65, at("2026-12-15T14:00:00Z")).unwrap();
        assert!(gdansk.alerts.is_empty());
        // After both expiry times nothing remains.
        let later = alerts_from_json(raw, 53.78, 20.48, at("2026-12-16T08:00:00Z")).unwrap();
        assert!(later.alerts.is_empty());
    }

    #[test]
    fn hydro_tile_is_contextual_on_the_warning_threshold() {
        let items: Vec<Value> = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/imgw_hydro.json"
        ))
        .unwrap();
        // Iłowa: 182 cm vs warning threshold 180 cm -> shown.
        let active = parse_hydro_item(&items[0], 51.52, 15.18).expect("active gauge");
        assert_eq!(active.station, "Iłowa");
        assert_eq!(active.water, "Czerna Mała");
        assert_eq!(active.level, 182.0);
        assert_eq!(active.unit, "cm");
        assert!(active.updated.starts_with("2026-12-15T14:50:00+01:00"));
        // Przewoźniki: 229 cm vs warning threshold 300 cm -> hidden.
        assert!(parse_hydro_item(&items[1], 51.52, 14.82).is_none());
    }

}