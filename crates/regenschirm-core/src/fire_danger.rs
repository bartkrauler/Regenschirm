//! DWD Forest Fire Danger Index (Waldbrandgefahrenindex / WBI, no API key).
//! Fetches the DWD station table and the nearest station's 5-day forecast.

use crate::api::{get_bytes_url, get_bytes_url_optional, ApiResult};
use crate::cache::{Cache, MAX_AGE_SECS};
use crate::i18n::tr;
use crate::pollen::distance_km;
use chrono::{Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::io::Read;

pub const STATIONS_URL: &str = "https://opendata.dwd.de/climate_environment/CDC/derived_germany/fire_danger_index/woodland/forecast/recent/derived_germany_fire_danger_index_woodland_forecast_recent_v2-3--0_stations_list.txt";
const FORECAST_PREFIX: &str = "https://opendata.dwd.de/climate_environment/CDC/derived_germany/fire_danger_index/woodland/forecast/recent/derived_germany_fire_danger_index_woodland_forecast_recent_";
const FORECAST_SUFFIX: &str = "_v2-3--0.csv.gz";

pub const GLFI_STATIONS_URL: &str = "https://opendata.dwd.de/climate_environment/CDC/derived_germany/fire_danger_index/grassland/forecast/recent/derived_germany_fire_danger_index_grassland_forecast_recent_v2-0--0_stations_list.txt";
const GLFI_FORECAST_PREFIX: &str = "https://opendata.dwd.de/climate_environment/CDC/derived_germany/fire_danger_index/grassland/forecast/recent/derived_germany_fire_danger_index_grassland_forecast_recent_";
const GLFI_FORECAST_SUFFIX: &str = "_v2-0--0.csv.gz";

const MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WbiStation {
    pub id: u32,
    pub lat: f64,
    pub lon: f64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FireDangerDay {
    pub date: String,
    pub level: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NearbyWildfires {
    pub count: u32,
    pub nearest_km: f64,
    pub radius_km: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FireDangerReport {
    pub station_name: String,
    pub distance_km: f64,
    pub issued_date: String,
    /// Calendar-dated DWD danger levels 1..=5 (up to 5 days).
    pub days: Vec<FireDangerDay>,
    /// Optional DWD grassland fire danger index (GLFI) alongside woodland (WBI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grassland: Option<Box<FireDangerReport>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearby_fires: Option<NearbyWildfires>,
}

impl FireDangerReport {
    pub fn today(&self, date: NaiveDate) -> Option<u8> {
        let key = date.to_string();
        self.days.iter().find(|d| d.date == key).map(|d| d.level)
    }

    pub fn grassland_today(&self, date: NaiveDate) -> Option<u8> {
        self.grassland.as_ref().and_then(|g| g.today(date))
    }

    /// Highest danger level today across woodland (WBI) and grassland (GLFI).
    pub fn peak_today(&self, date: NaiveDate) -> Option<u8> {
        match (self.today(date), self.grassland_today(date)) {
            (Some(w), Some(g)) => Some(w.max(g)),
            (Some(w), None) => Some(w),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        }
    }

    /// Whether today's peak comes solely from grassland (WBI absent or strictly lower).
    pub fn grassland_leads_today(&self, date: NaiveDate) -> bool {
        self.grassland_today(date)
            .is_some_and(|g| self.today(date).is_none_or(|w| g > w))
    }
}

pub fn level_label(level: u8) -> String {
    match level {
        1 => tr("Very low"),
        2 => tr("Low"),
        3 => tr("Moderate"),
        4 => tr("High"),
        5 => tr("Very high"),
        _ => tr("Unknown"),
    }
}

/// Parse DWD's ISO-8859-1 semicolon-delimited station list.
pub fn parse_stations(bytes: &[u8]) -> Vec<WbiStation> {
    let text: String = bytes.iter().map(|&b| b as char).collect();
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if idx == 0 {
            continue;
        }
        let cols: Vec<&str> = line.split(';').map(str::trim).collect();
        if cols.len() < 5 {
            continue;
        }
        let (Ok(id), Ok(lat), Ok(lon)) = (
            cols[0].parse::<u32>(),
            cols[2].parse::<f64>(),
            cols[3].parse::<f64>(),
        ) else {
            continue;
        };
        if !cols[4].is_empty() && lat.is_finite() && lon.is_finite() {
            out.push(WbiStation {
                id,
                lat,
                lon,
                name: cols[4].to_string(),
            });
        }
    }
    out
}

/// The station list is shared by all locations, so it caches under a fixed
/// dummy coordinate key for `MAX_AGE_SECS` (24 h).
fn load_stations_for(
    cache: &Cache,
    cache_key: &str,
    url: &str,
    label: &str,
) -> ApiResult<Vec<WbiStation>> {
    if let Some((cached, _)) = cache.load::<Vec<WbiStation>>(cache_key, 0.0, 0.0, MAX_AGE_SECS)
        && !cached.is_empty() {
            return Ok(cached);
        }
    let bytes = get_bytes_url(url, &[], MAX_BYTES as u64)?;
    let stations = parse_stations(&bytes);
    if stations.is_empty() {
        return Err(format!("{label} station list is empty"));
    }
    cache.save(cache_key, 0.0, 0.0, &stations);
    Ok(stations)
}

/// Decompress a `.csv.gz` payload safely with a 1 MiB ceiling and parse the
/// latest forecast row valid for `today`.
pub fn parse_forecast_gz(
    gz: &[u8],
    station: &WbiStation,
    dist_km: f64,
    today: NaiveDate,
) -> ApiResult<Option<FireDangerReport>> {
    let mut text = String::new();
    flate2::read::GzDecoder::new(gz)
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("WBI gzip: {e}"))?;
    if text.len() > MAX_BYTES {
        return Err("WBI forecast exceeds size limit".into());
    }
    parse_forecast_csv(&text, station, dist_km, today)
}

pub fn parse_forecast_csv(
    csv: &str,
    station: &WbiStation,
    dist_km: f64,
    today: NaiveDate,
) -> ApiResult<Option<FireDangerReport>> {
    let line = csv
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("StationsID"))
        .ok_or("WBI forecast has no rows")?;

    let cols: Vec<&str> = line.split(';').map(str::trim).collect();
    if cols.len() < 3 {
        return Err("WBI row too short".into());
    }
    let date_part = cols[1].split_whitespace().next().unwrap_or("");
    let termin = NaiveDate::parse_from_str(date_part, "%Y%m%d")
        .map_err(|e| format!("WBI date: {e}"))?;
    let age_days = today.signed_duration_since(termin).num_days();
    if !(0..=2).contains(&age_days) {
        // Accept today or up to two days old (weekend/holiday gaps); future
        // rows and stale off-season files mean there is no current forecast.
        return Ok(None);
    }
    // Keep column positions fixed so missing/invalid slots never shift later dates onto today.
    let days: Vec<FireDangerDay> = cols[2..]
        .iter()
        .enumerate()
        .filter_map(|(offset, col)| {
            let slot_date = termin + Duration::days(offset as i64);
            if slot_date < today {
                return None;
            }
            let level = col.parse::<u8>().ok().filter(|&v| (1..=5).contains(&v))?;
            Some(FireDangerDay {
                date: slot_date.to_string(),
                level,
            })
        })
        .take(5)
        .collect();
    if days.is_empty() {
        return Ok(None);
    }
    Ok(Some(FireDangerReport {
        station_name: station.name.clone(),
        distance_km: dist_km,
        issued_date: termin.to_string(),
        days,
        grassland: None,
        nearby_fires: None,
    }))
}

#[allow(clippy::too_many_arguments)]
fn fetch_index(
    cache: &Cache,
    lat: f64,
    lon: f64,
    cache_key: &str,
    stations_url: &str,
    prefix: &str,
    suffix: &str,
    label: &str,
) -> ApiResult<Option<FireDangerReport>> {
    let stations = load_stations_for(cache, cache_key, stations_url, label)?;
    let Some((dist, station)) = stations
        .iter()
        .map(|s| (distance_km(lat, lon, s.lat, s.lon), s))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(d, _)| *d <= 120.0)
    else {
        return Ok(None);
    };
    let url = format!("{prefix}{}{suffix}", station.id);
    // A missing file (404) means "no data"; every other network or parse error
    // must propagate so callers keep the cached report alive.
    let Some(gz) = get_bytes_url_optional(&url, &[], MAX_BYTES as u64)? else {
        return Ok(None);
    };
    parse_forecast_gz(&gz, station, dist, Local::now().date_naive())
        .map_err(|e| format!("{label} {}", e.strip_prefix("WBI ").unwrap_or(&e)))
}

fn merge_reports(
    wbi: ApiResult<Option<FireDangerReport>>,
    glfi: ApiResult<Option<FireDangerReport>>,
) -> ApiResult<Option<FireDangerReport>> {
    match (wbi?, glfi?) {
        (Some(mut woodland), grass) => {
            woodland.grassland = grass.map(Box::new);
            Ok(Some(woodland))
        }
        (None, Some(grass)) => Ok(Some(FireDangerReport {
            station_name: grass.station_name.clone(),
            distance_km: grass.distance_km,
            issued_date: grass.issued_date.clone(),
            days: Vec::new(),
            grassland: Some(Box::new(grass)),
            nearby_fires: None,
        })),
        (None, None) => Ok(None),
    }
}

/// Nearest WBI (woodland) and GLFI (grassland) stations within 120 km; `None`
/// outside Germany or when neither index has current data.
pub fn fetch(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<FireDangerReport>> {
    if !(47.2..=55.1).contains(&lat) || !(5.8..=15.1).contains(&lon) {
        return Ok(None);
    }
    let (wbi, glfi) = std::thread::scope(|scope| {
        let wbi_task = scope.spawn(|| {
            fetch_index(
                cache, lat, lon, "wbi_stations", STATIONS_URL,
                FORECAST_PREFIX, FORECAST_SUFFIX, "WBI",
            )
        });
        let glfi_task = scope.spawn(|| {
            fetch_index(
                cache, lat, lon, "glfi_stations", GLFI_STATIONS_URL,
                GLFI_FORECAST_PREFIX, GLFI_FORECAST_SUFFIX, "GLFI",
            )
        });
        (
            wbi_task.join().unwrap_or_else(|_| Err("WBI worker failed".into())),
            glfi_task.join().unwrap_or_else(|_| Err("GLFI worker failed".into())),
        )
    });
    merge_reports(wbi, glfi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latin1_station_list() {
        let mut raw = b"Stationsindex; H\xf6he in m;Breite;L\xe4nge;Name;Bundesland\r\n".to_vec();
        raw.extend_from_slice(b"    44;   44; 52.93;  8.24;Gro\xdfenkneten;Niedersachsen\r\n");
        let list = parse_stations(&raw);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, 44);
        assert_eq!(list[0].name, "Großenkneten");
    }

    #[test]
    fn parses_gzip_csv_keeps_column_dates_and_handles_age() {
        use std::io::Write;
        let station = WbiStation {
            id: 1001,
            lat: 52.5,
            lon: 13.4,
            name: "Berlin".into(),
        };
        let csv = "StationsID;Termin;wbi_0;wbi_1;wbi_2;wbi_3;wbi_4;wbi_5;wbi_6\n\
                   1001;20260710 04:14;-999;3;4;4;3;2;1\n";
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(csv.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();

        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let rep = parse_forecast_gz(&gz, &station, 5.2, today).unwrap().expect("report");
        // Missing wbi_0 must NOT pull tomorrow's level (3) onto today.
        assert_eq!(rep.today(today), None);
        assert_eq!(rep.days[0].date, "2026-07-11");
        assert_eq!(rep.days[0].level, 3);

        // On July 11, July 11's slot is today.
        let next_day = NaiveDate::from_ymd_opt(2026, 7, 11).unwrap();
        let rep2 = parse_forecast_gz(&gz, &station, 5.2, next_day).unwrap().expect("report");
        assert_eq!(rep2.today(next_day), Some(3));

        // More than 2 days stale is rejected.
        let stale = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        assert!(parse_forecast_gz(&gz, &station, 5.2, stale).unwrap().is_none());
    }

    #[test]
    fn parses_glfi_csv_and_merges_with_wbi() {
        use std::io::Write;
        let station = WbiStation {
            id: 1001,
            lat: 52.5,
            lon: 13.4,
            name: "Berlin".into(),
        };
        let glfi_csv = "StationsID;Termin;glfi_0;glfi_1;glfi_2;glfi_3;glfi_4;glfi_5;glfi_6\n\
                        1001;20260710 04:14;4;3;2;2;1;1;1\n";
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(glfi_csv.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();

        let today = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();
        let glfi = parse_forecast_gz(&gz, &station, 3.0, today).unwrap().expect("glfi");
        assert_eq!(glfi.today(today), Some(4));

        let wbi = FireDangerReport {
            station_name: "Berlin".into(),
            distance_km: 5.0,
            issued_date: "2026-07-10".into(),
            days: vec![FireDangerDay { date: "2026-07-10".into(), level: 2 }],
            grassland: None,
            nearby_fires: None,
        };
        let merged = merge_reports(Ok(Some(wbi.clone())), Ok(Some(glfi.clone()))).unwrap().unwrap();
        assert_eq!(merged.today(today), Some(2));
        assert_eq!(merged.grassland_today(today), Some(4));
        assert_eq!(merged.peak_today(today), Some(4));
        assert!(merged.grassland_leads_today(today));
        assert!(!wbi.grassland_leads_today(today));

        // Tie keeps woodland label (not grassland-only).
        let tie = FireDangerReport {
            days: vec![FireDangerDay { date: "2026-07-10".into(), level: 4 }],
            grassland: Some(Box::new(glfi.clone())),
            ..wbi.clone()
        };
        assert!(!tie.grassland_leads_today(today));

        // Grassland-only survives when woodland is absent.
        let grass_only = merge_reports(Ok(None), Ok(Some(glfi.clone()))).unwrap().unwrap();
        assert_eq!(grass_only.today(today), None);
        assert_eq!(grass_only.grassland_today(today), Some(4));
        assert_eq!(grass_only.peak_today(today), Some(4));
        assert!(grass_only.grassland_leads_today(today));

        // Errors are not masked as Ok(None) or partial reports.
        assert!(merge_reports(Ok(None), Err("network".into())).is_err());
        assert!(merge_reports(Err("wbi".into()), Ok(None)).is_err());
        assert!(merge_reports(Ok(Some(wbi)), Err("network".into())).is_err());
        assert!(merge_reports(Err("wbi".into()), Ok(Some(glfi))).is_err());

        // Cached JSON without `grassland` still deserializes.
        let legacy = r#"{"station_name":"Berlin","distance_km":5.0,"issued_date":"2026-07-10","days":[]}"#;
        let parsed: FireDangerReport = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.grassland, None);
    }
}
