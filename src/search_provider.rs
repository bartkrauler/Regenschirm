//! GNOME Shell search provider (`org.gnome.Shell.SearchProvider2`) and
//! widget data endpoint (`io.github.bartkrauler.Regenschirm.WidgetData`).
//!
//! Runs as a lightweight D-Bus-activated helper (`regenschirm --search-provider`)
//! on its own GLib main loop. Both interfaces share one object path: the search
//! provider matches saved/current places and returns temperature, condition and
//! rain-nowcast metadata; `WidgetData.GetSnapshot` builds the JSON snapshot
//! consumed by the bundled GNOME Shell extension and `GetIpLocation` backs its
//! IP fallback. All data comes from `regenschirm-core`, so the extension has no
//! direct upstream HTTP fetches.
//!
//! Threading/lifecycle: blocking requests run on worker threads
//! (`gio::spawn_blocking`) so the GLib loop never stalls; `ActivityGuard` keeps
//! the service alive while work is in flight, and the process exits after
//! `IDLE_TIMEOUT` idle seconds so D-Bus can activate it again on demand.

use crate::settings::Settings;
use chrono::{DateTime, Utc};
use gio::prelude::*;
use regenschirm_core::air::AirResponse;
use regenschirm_core::api::{AlertsResponse, CurrentResponse, WeatherResponse};
use regenschirm_core::pollen::{PollenKind, PollenLevel, PollenReport};
use regenschirm_core::radar::Nowcast;
use regenschirm_core::storms::StormData;
use regenschirm_core::uv::OfficialUvReport;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Well-known name GNOME Shell activates; the same path hosts both interfaces.
pub const BUS_NAME: &str = "io.github.bartkrauler.Regenschirm.SearchProvider";
pub const OBJECT_PATH: &str = "/io/github/bartkrauler/Regenschirm/SearchProvider";
pub const INTERFACE: &str = "org.gnome.Shell.SearchProvider2";
pub const WIDGET_INTERFACE: &str = "io.github.bartkrauler.Regenschirm.WidgetData";

/// Introspection XML defines the exact D-Bus signatures GNOME Shell calls; keep
/// method names and argument order in sync with the handlers below.
const INTERFACE_XML: &str = r#"<node>
  <interface name="org.gnome.Shell.SearchProvider2">
    <method name="GetInitialResultSet">
      <arg type="as" name="terms" direction="in" />
      <arg type="as" name="results" direction="out" />
    </method>
    <method name="GetSubsearchResultSet">
      <arg type="as" name="previous_results" direction="in" />
      <arg type="as" name="terms" direction="in" />
      <arg type="as" name="results" direction="out" />
    </method>
    <method name="GetResultMetas">
      <arg type="as" name="identifiers" direction="in" />
      <arg type="aa{sv}" name="metas" direction="out" />
    </method>
    <method name="ActivateResult">
      <arg type="s" name="identifier" direction="in" />
      <arg type="as" name="terms" direction="in" />
      <arg type="u" name="timestamp" direction="in" />
    </method>
    <method name="LaunchSearch">
      <arg type="as" name="terms" direction="in" />
      <arg type="u" name="timestamp" direction="in" />
    </method>
  </interface>
</node>"#;

/// `WidgetData` contract with the shell extension: lat/lon are validated in the
/// handler before any fetch, and `GetSnapshot` returns `WidgetSnapshot` JSON.
const WIDGET_INTERFACE_XML: &str = r#"<node>
  <interface name="io.github.bartkrauler.Regenschirm.WidgetData">
    <method name="GetSnapshot">
      <arg type="d" name="lat" direction="in" />
      <arg type="d" name="lon" direction="in" />
      <arg type="s" name="place" direction="in" />
      <arg type="s" name="snapshot" direction="out" />
    </method>
    <method name="GetIpLocation">
      <arg type="s" name="location" direction="out" />
    </method>
  </interface>
</node>"#;

/// Trigger words in supported languages; folded with `fold` before matching so
/// accented forms (sää, väder, prévisions) match typed ASCII or native input.
const KEYWORDS: &[&str] = &[
    "weather", "wetter", "regenschirm", "umbrella", "paraguas", "parapluie",
    "paraply", "sateenvarjo", "parasol", "meteo", "forecast", "vorhersage",
    "pogoda", "sää", "sade", "väder", "vær", "vejr", "tiempo", "previsions",
    "prognoza",
];

#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    name: String,
    lat: f64,
    lon: f64,
}

/// Lowercase and strip common diacritics so search is accent-insensitive;
/// combining marks left after lowercasing (e.g. İ) are dropped.
fn fold(s: &str) -> String {
    let mut out = String::new();
    for ch in s.to_lowercase().chars() {
        match ch {
            'ä' | 'á' | 'à' | 'â' | 'ã' | 'å' | 'ą' | 'ā' | 'ă' => out.push('a'),
            'ö' | 'ó' | 'ò' | 'ô' | 'õ' | 'ø' | 'ő' | 'ō' | 'ŏ' => out.push('o'),
            'ü' | 'ú' | 'ù' | 'û' | 'ū' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'é' | 'è' | 'ê' | 'ë' | 'ę' | 'ě' | 'ē' | 'ė' | 'ĕ' => out.push('e'),
            'í' | 'ì' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => out.push('i'),
            'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => out.push('c'),
            'ñ' | 'ń' | 'ň' | 'ņ' => out.push('n'),
            'ś' | 'š' | 'ş' | 'ŝ' | 'ș' => out.push('s'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'ř' | 'ŕ' | 'ŗ' => out.push('r'),
            'ď' | 'đ' | 'ð' => out.push('d'),
            'ť' | 'ţ' | 'ț' => out.push('t'),
            'ľ' | 'ļ' | 'ĺ' => out.push('l'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'ğ' | 'ģ' | 'ġ' => out.push('g'),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ß' => out.push_str("ss"),
            'ł' => out.push('l'),
            // Combining marks left behind by decomposition (e.g. İ -> i + U+0307).
            '\u{0300}'..='\u{036F}' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn is_keyword(term: &str) -> bool {
    KEYWORDS.iter().any(|keyword| fold(keyword) == term)
}

/// Opaque result id sent to GNOME Shell and passed back to `GetResultMetas` /
/// `ActivateResult`: `lat|lon|name` with 4-decimal coordinates.
fn result_id(c: &Candidate) -> String {
    format!("{:.4}|{:.4}|{}", c.lat, c.lon, c.name)
}

fn parse_result_id(id: &str) -> Option<(f64, f64, String)> {
    let mut parts = id.splitn(3, '|');
    let lat: f64 = parts.next()?.parse().ok()?;
    let lon: f64 = parts.next()?.parse().ok()?;
    // D-Bus callers can send any id; never fetch or cache for NaN/out-of-range.
    regenschirm_core::location::validate(lat, lon).ok()?;
    let name = parts.next()?.to_string();
    Some((lat, lon, name))
}

/// The GUI writes this cache file with location/units/language; search
/// candidates use its lat/lon/place for the automatic-location entry.
fn read_widget_config() -> Option<crate::widget::WidgetConfig> {
    let text = std::fs::read_to_string(crate::widget::config_path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// Search entries: current place (manual city or last automatic fix from
/// widget-config) first, then saved places deduplicated to ~1 km.
fn candidates(settings: &Settings) -> Vec<Candidate> {
    let show_state = settings.boolean("show-state");
    let show_country = settings.boolean("show-country");
    let fmt = |raw: &str| {
        regenschirm_core::location::format_place(raw, None, None, show_state, show_country)
    };
    let mut out: Vec<Candidate> = Vec::new();
    if settings.string("location-mode") == "city" {
        let raw = settings.string("city-name");
        if !raw.is_empty() {
            out.push(Candidate {
                name: fmt(&raw),
                lat: settings.double("city-lat"),
                lon: settings.double("city-lon"),
            });
        }
    } else if let Some(cfg) = read_widget_config() {
        if let (Some(lat), Some(lon)) = (cfg.lat, cfg.lon) {
            let name = cfg
                .place
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| crate::i18n::tr("My location"));
            out.push(Candidate { name, lat, lon });
        }
    }
    for place in regenschirm_core::location::parse_saved(&settings.string("saved-locations")) {
        if out
            .iter()
            .any(|c| (c.lat - place.lat).abs() < 0.01 && (c.lon - place.lon).abs() < 0.01)
        {
            continue;
        }
        out.push(Candidate { name: fmt(&place.name), lat: place.lat, lon: place.lon });
    }
    out
}

fn search_candidates(candidates: &[Candidate], terms: &[String]) -> Vec<Candidate> {
    let folded: Vec<String> = terms.iter().map(|t| fold(t)).filter(|t| !t.is_empty()).collect();
    if folded.is_empty() {
        return Vec::new();
    }
    let name_terms: Vec<&String> = folded.iter().filter(|t| !is_keyword(t)).collect();
    if name_terms.is_empty() {
        if folded.iter().any(|t| is_keyword(t)) {
            return candidates.iter().take(1).cloned().collect();
        }
        return Vec::new();
    }
    candidates
        .iter()
        .filter(|c| {
            let name = fold(&c.name);
            name_terms.iter().all(|t| name.contains(t.as_str()))
        })
        .take(3)
        .cloned()
        .collect()
}

fn search_ids(candidates: &[Candidate], terms: &[String]) -> Vec<String> {
    search_candidates(candidates, terms).iter().map(result_id).collect()
}

fn subsearch_ids(
    candidates: &[Candidate],
    previous: &[String],
    terms: &[String],
) -> Vec<String> {
    let allowed = search_ids(candidates, terms);
    previous
        .iter()
        .filter(|id| allowed.contains(id))
        .cloned()
        .collect()
}

fn meta_text(current: Option<&regenschirm_core::api::CurrentWeather>, nowcast: Option<&str>, units: &crate::units::Units) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(w) = current {
        if let Some(t) = w.temperature {
            parts.push(units.temperature(t));
        }
        if w.condition.is_some() {
            parts.push(regenschirm_core::viewmodel::condition_text(w.condition.as_deref()));
        }
    }
    if let Some(text) = nowcast {
        parts.push(text.to_string());
    }
    parts.join(" · ")
}

type MetaCache = HashMap<(i32, i32), (Instant, String)>;
type NowcastCache = HashMap<(i32, i32), (Instant, Option<String>)>;

static META_CACHE: OnceLock<Mutex<MetaCache>> = OnceLock::new();
static NOWCAST_CACHE: OnceLock<Mutex<NowcastCache>> = OnceLock::new();

/// In-memory caches key places on a ~1 km grid (0.01 degree) so tiny GPS jitter
/// does not duplicate fetches.
fn place_key(lat: f64, lon: f64) -> (i32, i32) {
    ((lat * 100.0).round() as i32, (lon * 100.0).round() as i32)
}

fn local_tz() -> String {
    let id = glib::TimeZone::local().identifier().to_string();
    if id.is_empty() { "Etc/UTC".to_string() } else { id }
}

/// Fetch current weather (unless fresh in disk cache, avoiding overwrite of a
/// newer entry that landed concurrently) and a 5-minute rain nowcast for search
/// metadata.
fn fresh_meta(lat: f64, lon: f64, units: crate::units::Units, tz: &str, coverage: &str) -> String {
    let cache = crate::cache::instance();
    let current = match cache.load::<regenschirm_core::api::CurrentResponse>(
        "current",
        lat,
        lon,
        30 * 60,
    ) {
        Some((cur, _)) => Some(cur),
        None => {
            let started = std::time::SystemTime::now();
            let fetched = regenschirm_core::api::current_weather(lat, lon, tz).ok();
            if let Some(c) = &fetched {
                // A newer entry may have landed while we fetched (e.g. the GUI).
                let newer = cache.load::<regenschirm_core::api::CurrentResponse>(
                    "current", lat, lon, 30 * 60,
                ).is_some_and(|(_, saved)| saved > started);
                if !newer {
                    cache.save("current", lat, lon, c);
                }
            }
            fetched
        }
    };
    let key = place_key(lat, lon);
    let nowcast = if regenschirm_core::provider::capabilities_for(lat, lon).rain_nowcast {
        let cell = NOWCAST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let cached = cell
            .lock()
            .unwrap()
            .get(&key)
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(300))
            .map(|(_, text)| text.clone());
        match cached {
            Some(text) => text,
            None => {
                let raw = regenschirm_core::provider::rain_nowcast(
                    lat,
                    lon,
                    tz,
                    chrono::Utc::now(),
                    coverage,
                )
                .ok()
                .flatten();
                let text = raw
                    .as_ref()
                    .and_then(|nc| regenschirm_core::viewmodel::nowcast_text(Some(nc), &units));
                let mut map = cell.lock().unwrap();
                map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
                map.insert(key, (Instant::now(), text.clone()));
                text
            }
        }
    } else {
        None
    };
    meta_text(current.as_ref().map(|c| &c.weather), nowcast.as_deref(), &units)
}

/// Offline/timeout fallback for search metadata: current weather up to 24 h old
/// plus a nowcast from the in-memory 5-minute cache.
fn cached_meta(lat: f64, lon: f64, units: &crate::units::Units) -> String {
    let current = crate::cache::instance()
        .load::<regenschirm_core::api::CurrentResponse>("current", lat, lon, 24 * 3600)
        .map(|(c, _)| c);
    let nowcast = NOWCAST_CACHE
        .get()
        .and_then(|cell| cell.lock().ok()?.get(&place_key(lat, lon)).cloned())
        .and_then(|(at, text)| (at.elapsed() < Duration::from_secs(300)).then_some(text).flatten());
    meta_text(current.as_ref().map(|c| &c.weather), nowcast.as_deref(), units)
}

/// Search-result description with a 2.5 s cap: if the fetch misses the cap it
/// keeps running detached to warm the cache while the caller gets disk fallback;
/// the inflight set prevents piling up workers for the same place.
fn description_for(lat: f64, lon: f64, units: &crate::units::Units, coverage: &str) -> String {
    let key = place_key(lat, lon);
    let cell = META_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((at, text)) = cell.lock().unwrap().get(&key) {
        if at.elapsed() < Duration::from_secs(300) {
            return text.clone();
        }
    }
    // A timed-out fetch keeps running for up to 25 s; never pile up more
    // detached threads for the same place while one is in flight.
    let inflight = INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = inflight.lock() {
        if !set.insert(key) {
            return cached_meta(lat, lon, units);
        }
    }
    let tz = local_tz();
    let units_copy = *units;
    let coverage = coverage.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _guard = InflightGuard { key, set: inflight };
        let _ = tx.send(fresh_meta(lat, lon, units_copy, &tz, &coverage));
    });
    let text = match rx.recv_timeout(Duration::from_millis(2500)) {
        Ok(text) => text,
        // On timeout return the disk fallback uncached: the detached fetch may
        // still land fresh data in the cache seconds later.
        Err(_) => return cached_meta(lat, lon, units),
    };
    let mut map = cell.lock().unwrap();
    map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
    map.insert(key, (Instant::now(), text.clone()));
    text
}

static INFLIGHT: OnceLock<Mutex<HashSet<(i32, i32)>>> = OnceLock::new();

struct InflightGuard {
    key: (i32, i32),
    set: &'static Mutex<HashSet<(i32, i32)>>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.set.lock() {
            set.remove(&self.key);
        }
    }
}

fn meta_for(id: &str, units: &crate::units::Units, coverage: &str) -> glib::VariantDict {
    let dict = glib::VariantDict::default();
    dict.insert("id", id.to_string());
    match parse_result_id(id) {
        Some((lat, lon, name)) => {
            dict.insert("name", name);
            let desc = description_for(lat, lon, units, coverage);
            if !desc.is_empty() {
                dict.insert("description", desc);
            }
        }
        None => {
            dict.insert("name", id.to_string());
        }
    }
    dict
}

/// Compact, stable JSON contract between the `WidgetData` endpoint and the
/// GNOME Shell extension. Units stay metric (Celsius, km/h, degrees) so the
/// extension can apply the user's unit and language preferences locally.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetSnapshot {
    pub provider: String,
    pub place: String,
    pub updated_ms: i64,
    pub current: Option<WidgetCurrent>,
    pub tmin_24h: Option<f64>,
    pub tmax_24h: Option<f64>,
    pub hourly_5h: Vec<WidgetHour>,
    pub alerts: Vec<WidgetAlert>,
    pub rain_nowcast: Option<WidgetNowcast>,
    pub storm_nowcast: Option<WidgetNowcast>,
    pub sun: WidgetSun,
    pub uv_current: Option<u8>,
    pub uv_peak: Option<u8>,
    pub aqi: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aqhi: Option<f64>,
    pub pollen: Option<WidgetPollen>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetCurrent {
    pub timestamp: String,
    pub temperature: Option<f64>,
    pub icon: Option<String>,
    pub condition: Option<String>,
    pub wind_speed: Option<f64>,
    pub wind_direction: Option<f64>,
    pub wind_gust: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetHour {
    pub timestamp: String,
    pub temperature: Option<f64>,
    pub icon: Option<String>,
    pub condition: Option<String>,
    pub precipitation_probability: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetAlert {
    pub severity: Option<String>,
    pub expires: Option<String>,
    pub event_de: Option<String>,
    pub event_en: Option<String>,
    pub headline_de: Option<String>,
    pub headline_en: Option<String>,
    pub civil: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetNowcast {
    /// "dry" | "raining" | "starting" for rain, "active" | "starting" for storms.
    pub state: String,
    pub starts_in_min: Option<i64>,
    pub ends_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WidgetSun {
    pub sunrise: Option<String>,
    pub sunset: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetPollen {
    pub kind: String,
    /// "moderate" | "moderate-high" | "high".
    pub level: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WidgetIpLocation {
    pub lat: f64,
    pub lon: f64,
    pub place: Option<String>,
}

#[derive(Default)]
struct SnapshotInputs {
    current: Option<CurrentResponse>,
    weather: Option<WeatherResponse>,
    alerts: Option<AlertsResponse>,
    rain_nowcast: Option<Nowcast>,
    storms: Option<StormData>,
    air: Option<AirResponse>,
    official_uv: Option<OfficialUvReport>,
    pollen: Option<PollenReport>,
}

enum SnapshotPart {
    Current(Option<CurrentResponse>),
    Weather(Option<WeatherResponse>),
    Alerts(Option<AlertsResponse>),
    Rain(Option<Nowcast>),
    Storms(Option<StormData>),
    Air(Option<AirResponse>),
    Uv(Option<OfficialUvReport>),
    Pollen(Option<PollenReport>),
}

type PartKey = (i32, i32, &'static str);
static WIDGET_PARTS_INFLIGHT: OnceLock<Mutex<HashSet<PartKey>>> = OnceLock::new();

struct PartInflight {
    key: PartKey,
}

impl Drop for PartInflight {
    fn drop(&mut self) {
        if let Some(cell) = WIDGET_PARTS_INFLIGHT.get() {
            if let Ok(mut set) = cell.lock() {
                set.remove(&self.key);
            }
        }
    }
}

fn begin_part_inflight(place: (i32, i32), source: &'static str) -> Option<PartInflight> {
    let key = (place.0, place.1, source);
    let cell = WIDGET_PARTS_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    if cell
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(key)
    {
        Some(PartInflight { key })
    } else {
        None
    }
}

/// Spawn one snapshot source fetch; skips if the same place/source is already in
/// flight (the guard clears on drop), and reports back over `tx`.
fn spawn_snapshot_part<T: Send + 'static>(
    tx: Sender<SnapshotPart>,
    place: (i32, i32),
    source: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
    wrap: fn(T) -> SnapshotPart,
) {
    let Some(guard) = begin_part_inflight(place, source) else {
        return;
    };
    std::thread::spawn(move || {
        let _guard = guard;
        let _ = tx.send(wrap(work()));
    });
}

fn place_from_alerts(alerts: Option<&AlertsResponse>, show_state: bool) -> String {
    let Some(location) = alerts.and_then(|resp| resp.location.as_ref()) else {
        return String::new();
    };
    let Some(name) = location.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) else {
        return String::new();
    };
    let state = location.state.as_deref().map(str::trim).filter(|state| !state.is_empty());
    match (show_state, state) {
        (true, Some(state)) if !state.eq_ignore_ascii_case(name) => format!("{name}, {state}"),
        _ => name.to_string(),
    }
}

fn pollen_badge(report: &PollenReport, filter_keys: &[String]) -> Option<WidgetPollen> {
    if filter_keys.is_empty() {
        return None;
    }
    let selected = PollenKind::from_keys(filter_keys);
    if selected.is_empty() {
        return None;
    }
    let (kind, level) = report.highest_today_filtered(&selected)?;
    let level_key = match level {
        PollenLevel::Moderate => "moderate",
        PollenLevel::ModerateToHigh => "moderate-high",
        PollenLevel::High => "high",
        _ => return None,
    };
    Some(WidgetPollen { kind: kind.as_key().to_string(), level: level_key.to_string() })
}

fn rain_nowcast_json(nowcast: Option<&Nowcast>) -> Option<WidgetNowcast> {
    let (state, starts_in_min, ends_at) = match nowcast? {
        Nowcast::Dry => ("dry", None, None),
        Nowcast::Raining { ends_at } => ("raining", None, *ends_at),
        Nowcast::Starting { starts_in_min, ends_at } => ("starting", Some(*starts_in_min), *ends_at),
    };
    Some(WidgetNowcast {
        state: state.to_string(),
        starts_in_min,
        ends_at_ms: ends_at.map(|time| time.timestamp_millis()),
    })
}

fn storm_nowcast_json(
    storms: Option<&StormData>,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
    offset: chrono::FixedOffset,
) -> Option<WidgetNowcast> {
    let nowcast = storms?.nowcast(lat, lon, now, offset)?;
    let (state, starts_in_min, ends_at) = match nowcast {
        regenschirm_core::storms::StormNowcast::Active { ends_at } => ("active", None, ends_at),
        regenschirm_core::storms::StormNowcast::Approaching { starts_in_min, ends_at } => {
            ("starting", Some(starts_in_min), ends_at)
        }
    };
    Some(WidgetNowcast {
        state: state.to_string(),
        starts_in_min,
        ends_at_ms: ends_at.map(|time| time.timestamp_millis()),
    })
}

fn build_snapshot(
    lat: f64,
    lon: f64,
    place: &str,
    inputs: SnapshotInputs,
    show_state: bool,
    pollen_filter: &[String],
    now: DateTime<Utc>,
) -> WidgetSnapshot {
    let offset = regenschirm_core::provider::place_offset(lat, lon, now);
    let local_date = now.with_timezone(&offset).date_naive();
    let provider = regenschirm_core::provider::resolve(lat, lon);
    let place_name = if place.trim().is_empty() {
        place_from_alerts(inputs.alerts.as_ref(), show_state)
    } else {
        place.to_string()
    };

    let current = inputs.current.as_ref().map(|resp| {
        let w = &resp.weather;
        WidgetCurrent {
            timestamp: w.timestamp.clone(),
            temperature: w.temperature,
            icon: w.icon.clone(),
            condition: w.condition.clone(),
            wind_speed: w.wind_speed_10,
            wind_direction: w.wind_direction_10,
            wind_gust: w.wind_gust_speed_10,
        }
    });

    let mut records: Vec<(DateTime<Utc>, &regenschirm_core::api::WeatherRecord)> = inputs
        .weather
        .as_ref()
        .map(|resp| {
            resp.weather
                .iter()
                .filter_map(|record| {
                    regenschirm_core::api::parse_ts(&record.timestamp)
                        .map(|ts| (ts.with_timezone(&Utc), record))
                })
                .collect()
        })
        .unwrap_or_default();
    records.sort_by_key(|(ts, _)| *ts);
    let start24 = now - chrono::Duration::hours(1);
    let end24 = now + chrono::Duration::hours(24);
    let mut tmin_24h: Option<f64> = None;
    let mut tmax_24h: Option<f64> = None;
    for (ts, record) in &records {
        if *ts < start24 || *ts > end24 {
            continue;
        }
        let Some(temp) = record.temperature.filter(|temp| temp.is_finite()) else {
            continue;
        };
        tmin_24h = Some(tmin_24h.map_or(temp, |min| min.min(temp)));
        tmax_24h = Some(tmax_24h.map_or(temp, |max| max.max(temp)));
    }
    // Keep more than the five shown hours so the strip does not shrink while
    // the extension renders a cached snapshot across the next full hour.
    let hourly_5h = records
        .iter()
        .filter(|(ts, _)| *ts >= now && *ts <= end24)
        .take(24)
        .map(|(_, record)| WidgetHour {
            timestamp: record.timestamp.clone(),
            temperature: record.temperature,
            icon: record.icon.clone(),
            condition: record.condition.clone(),
            precipitation_probability: record.precipitation_probability,
        })
        .collect();

    let alerts = inputs
        .alerts
        .as_ref()
        .map(|resp| {
            let mut list: Vec<&regenschirm_core::api::Alert> =
                regenschirm_core::alerts::visible_alerts(resp, now)
                    .into_iter()
                    .filter(|alert| !alert.is_cancel)
                    .collect();
            regenschirm_core::alerts::sort_alerts(&mut list);
            list.into_iter()
                .map(|alert| WidgetAlert {
                    severity: alert.severity.clone(),
                    expires: alert.expires.clone(),
                    event_de: alert.event_de.clone(),
                    event_en: alert.event_en.clone(),
                    headline_de: alert.headline_de.clone(),
                    headline_en: alert.headline_en.clone(),
                    civil: regenschirm_core::alerts::is_civil(alert),
                })
                .collect()
        })
        .unwrap_or_default();

    let sun = regenschirm_core::sun::compute_at(lat, lon, now);
    let uv_current = inputs
        .air
        .as_ref()
        .and_then(|air| air.current.uv_index)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value.round().clamp(0.0, 255.0) as u8);
    let official_peak = inputs
        .official_uv
        .as_ref()
        .and_then(|report| report.for_date(local_date))
        .map(|(today, _, _)| today);
    let air_peak = inputs
        .air
        .as_ref()
        .and_then(|air| air.today_uv_peak())
        .map(|(value, _)| value.round().clamp(0.0, 255.0) as u8);
    let aqi = inputs
        .air
        .as_ref()
        .and_then(|air| air.current.european_aqi)
        .filter(|value| value.is_finite());
    let aqhi = inputs
        .air
        .as_ref()
        .and_then(|air| air.current.aqhi)
        .filter(|value| value.is_finite() && *value >= 0.0);
    let pollen = inputs
        .pollen
        .as_ref()
        .and_then(|report| pollen_badge(report, pollen_filter));

    WidgetSnapshot {
        provider: provider.as_key().to_string(),
        place: place_name,
        updated_ms: now.timestamp_millis(),
        current,
        tmin_24h,
        tmax_24h,
        hourly_5h,
        alerts,
        rain_nowcast: rain_nowcast_json(inputs.rain_nowcast.as_ref()),
        storm_nowcast: storm_nowcast_json(inputs.storms.as_ref(), lat, lon, now, offset),
        sun: WidgetSun { sunrise: sun.sunrise, sunset: sun.sunset },
        uv_current,
        uv_peak: official_peak.or(air_peak),
        aqi,
        aqhi,
        pollen,
    }
}

fn load_or_fetch<T>(
    cache: &crate::cache::Cache,
    name: &str,
    lat: f64,
    lon: f64,
    ttl_secs: u64,
    fetch: impl FnOnce() -> Result<T, String>,
) -> Option<T>
where
    T: Serialize + DeserializeOwned,
{
    load_or_fetch_opt(cache, name, lat, lon, ttl_secs, || fetch().map(Some))
}

/// Load a fresh disk entry or fetch and save it. `Ok(None)` is an explicit empty
/// upstream answer and must hide stale disk data; `Err` falls back to a stale
/// entry up to `MAX_AGE_SECS` for offline use.
fn load_or_fetch_opt<T>(
    cache: &crate::cache::Cache,
    name: &str,
    lat: f64,
    lon: f64,
    ttl_secs: u64,
    fetch: impl FnOnce() -> Result<Option<T>, String>,
) -> Option<T>
where
    T: Serialize + DeserializeOwned,
{
    if let Some((value, _)) = cache.load::<T>(name, lat, lon, ttl_secs as i64) {
        return Some(value);
    }
    match fetch() {
        Ok(Some(value)) => {
            cache.save(name, lat, lon, &value);
            Some(value)
        }
        Ok(None) => None,
        Err(_) => cache
            .load::<T>(name, lat, lon, crate::cache::MAX_AGE_SECS)
            .map(|(value, _)| value),
    }
}

const WIDGET_NOWCAST_TTL: Duration = Duration::from_secs(300);
/// Total time to wait for parallel source fetches before falling back to stale
/// cache values; keeps the D-Bus call well under GNOME Shell's timeout.
const SNAPSHOT_FETCH_BUDGET: Duration = Duration::from_secs(10);

type Timed<T> = (Instant, Option<T>);
static WIDGET_RAIN_CACHE: OnceLock<Mutex<HashMap<(i32, i32), Timed<Nowcast>>>> = OnceLock::new();
static WIDGET_STORM_CACHE: OnceLock<Mutex<HashMap<(i32, i32), Timed<StormData>>>> = OnceLock::new();

/// Shift a cached `Starting` nowcast forward by its age in whole minutes.
fn age_nowcast(nowcast: Nowcast, elapsed: Duration) -> Nowcast {
    let minutes = (elapsed.as_secs() / 60) as i64;
    if minutes <= 0 {
        return nowcast;
    }
    match nowcast {
        Nowcast::Starting { starts_in_min, ends_at } => Nowcast::Starting {
            starts_in_min: (starts_in_min - minutes).max(0),
            ends_at,
        },
        other => other,
    }
}

fn cached_rain_nowcast(lat: f64, lon: f64) -> Option<Nowcast> {
    let cell = WIDGET_RAIN_CACHE.get()?;
    let cached = cell
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&place_key(lat, lon))
        .filter(|(at, _)| at.elapsed() < WIDGET_NOWCAST_TTL)
        .copied()?;
    cached.1.map(|nowcast| age_nowcast(nowcast, cached.0.elapsed()))
}

/// In-memory 5-minute nowcast cache keyed by place (no disk persistence).
/// Cached nowcasts are aged so relative `starts_in_min` stays accurate.
fn widget_rain_nowcast(
    lat: f64,
    lon: f64,
    tz: &str,
    now: DateTime<Utc>,
    coverage: &str,
) -> Option<Nowcast> {
    let key = place_key(lat, lon);
    let cell = WIDGET_RAIN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cached = cell
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .filter(|(at, _)| at.elapsed() < WIDGET_NOWCAST_TTL)
        .copied();
    if let Some((at, value)) = cached {
        return value.map(|nowcast| age_nowcast(nowcast, at.elapsed()));
    }
    match regenschirm_core::provider::rain_nowcast(lat, lon, tz, now, coverage) {
        Ok(value) => {
            let mut map = cell.lock().unwrap_or_else(|error| error.into_inner());
            map.retain(|_, (at, _)| at.elapsed() < WIDGET_NOWCAST_TTL);
            map.insert(key, (Instant::now(), value));
            value
        }
        Err(_) => None,
    }
}

fn cached_storms(lat: f64, lon: f64) -> Option<StormData> {
    let cell = WIDGET_STORM_CACHE.get()?;
    let cached = cell
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&place_key(lat, lon))
        .filter(|(at, _)| at.elapsed() < WIDGET_NOWCAST_TTL)
        .cloned()?;
    cached.1
}

/// Same in-memory 5-minute cache pattern as `widget_rain_nowcast` for local
/// lightning/storm data; empty upstream data is cached as `None`.
fn widget_storms(lat: f64, lon: f64, now: DateTime<Utc>) -> Option<StormData> {
    let key = place_key(lat, lon);
    let cell = WIDGET_STORM_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cached = cell
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .filter(|(at, _)| at.elapsed() < WIDGET_NOWCAST_TTL)
        .cloned();
    if let Some((_, value)) = cached {
        return value;
    }
    match regenschirm_core::provider::storms_local(lat, lon, now) {
        Ok(data) => {
            let value = (!data.is_empty()).then_some(data);
            let mut map = cell.lock().unwrap_or_else(|error| error.into_inner());
            map.retain(|_, (at, _)| at.elapsed() < WIDGET_NOWCAST_TTL);
            map.insert(key, (Instant::now(), value.clone()));
            value
        }
        Err(_) => None,
    }
}

/// Build the widget snapshot for validated coordinates: fetch all sources in
/// parallel (sharing disk/process caches), wait up to `SNAPSHOT_FETCH_BUDGET`,
/// then fill missing parts from stale disk/cache entries before serializing.
fn fetch_snapshot(lat: f64, lon: f64, place: &str) -> Result<String, String> {
    regenschirm_core::location::validate(lat, lon)?;
    let now = Utc::now();
    let tz = local_tz();
    let caps = regenschirm_core::provider::capabilities_for(lat, lon);
    let settings = Settings::new();
    let show_state = settings.boolean("show-state");
    let pollen_filter = settings.strv("pollen-filter");
    let extend_horizon = settings.boolean("horizon-extend");
    let confidence = settings.boolean("confidence-band");
    let want_pollen = caps.pollen && !pollen_filter.is_empty();
    let cache = crate::cache::instance();
    // The app may cache weather with confidence bands or a different horizon;
    // the extension snapshot reads all compatible keys and always fetches
    // without confidence data, storing under the extension's own key.
    let app_weather_key = regenschirm_core::cache::weather_key(extend_horizon, confidence);
    let fetch_weather_key = regenschirm_core::cache::weather_key(extend_horizon, false);
    let legacy_weather_key = regenschirm_core::cache::weather_key(false, false);
    let mut weather_keys = vec![app_weather_key];
    if !weather_keys.contains(&fetch_weather_key) {
        weather_keys.push(fetch_weather_key.clone());
    }
    if !weather_keys.contains(&legacy_weather_key) {
        weather_keys.push(legacy_weather_key);
    }

    let key = place_key(lat, lon);
    let (tx, rx) = mpsc::channel::<SnapshotPart>();

    spawn_snapshot_part(
        tx.clone(),
        key,
        "current",
        {
            let tz = tz.clone();
            move || {
                load_or_fetch(
                    cache,
                    "current",
                    lat,
                    lon,
                    regenschirm_core::ttl::CURRENT_TTL_SECS,
                    || regenschirm_core::provider::current_weather(lat, lon, &tz),
                )
            }
        },
        SnapshotPart::Current,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "weather",
        {
            let tz = tz.clone();
            let weather_keys = weather_keys.clone();
            move || -> Option<WeatherResponse> {
                for key in &weather_keys {
                    if let Some((value, _)) = cache.load::<WeatherResponse>(
                        key,
                        lat,
                        lon,
                        regenschirm_core::ttl::WEATHER_TTL_SECS as i64,
                    ) {
                        return Some(value);
                    }
                }
                match regenschirm_core::provider::weather(
                    cache,
                    lat,
                    lon,
                    "",
                    "",
                    &tz,
                    extend_horizon,
                    false,
                ) {
                    Ok(resp) => {
                        cache.save(&fetch_weather_key, lat, lon, &resp);
                        Some(resp)
                    }
                    Err(_) => weather_keys.iter().find_map(|key| {
                        cache
                            .load::<WeatherResponse>(key, lat, lon, crate::cache::MAX_AGE_SECS)
                            .map(|(value, _)| value)
                    }),
                }
            }
        },
        SnapshotPart::Weather,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "alerts",
        {
            let tz = tz.clone();
            move || -> Option<AlertsResponse> {
                if !caps.warnings {
                    return None;
                }
                if let Some((resp, _)) = regenschirm_core::provider::cached_alerts(
                    cache,
                    lat,
                    lon,
                    regenschirm_core::ttl::ALERTS_TTL_SECS as i64,
                ) {
                    return Some(resp);
                }
                match regenschirm_core::provider::alerts_cached(cache, lat, lon, &tz) {
                    Ok(resp) => Some(resp),
                    Err(_) => regenschirm_core::provider::cached_alerts(
                        cache,
                        lat,
                        lon,
                        crate::cache::MAX_AGE_SECS,
                    )
                    .map(|(resp, _)| resp),
                }
            }
        },
        SnapshotPart::Alerts,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "rain",
        {
            let tz = tz.clone();
            move || -> Option<Nowcast> {
                if !caps.rain_nowcast {
                    return None;
                }
                widget_rain_nowcast(lat, lon, &tz, now, "100km")
            }
        },
        SnapshotPart::Rain,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "storms",
        move || -> Option<StormData> {
            if !caps.storms {
                return None;
            }
            widget_storms(lat, lon, now)
        },
        SnapshotPart::Storms,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "air",
        move || {
            load_or_fetch(
                cache,
                "air",
                lat,
                lon,
                regenschirm_core::ttl::AIR_TTL_SECS,
                || regenschirm_core::provider::air_quality(lat, lon),
            )
        },
        SnapshotPart::Air,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "uv",
        move || -> Option<OfficialUvReport> {
            if !regenschirm_core::provider::supports_official_uv(lat, lon) {
                return None;
            }
            load_or_fetch_opt(
                cache,
                "uv",
                lat,
                lon,
                regenschirm_core::ttl::UV_TTL_SECS,
                || regenschirm_core::provider::official_uv(lat, lon),
            )
        },
        SnapshotPart::Uv,
    );
    spawn_snapshot_part(
        tx.clone(),
        key,
        "pollen",
        move || -> Option<PollenReport> {
            if !want_pollen {
                return None;
            }
            load_or_fetch_opt(
                cache,
                "pollen",
                lat,
                lon,
                regenschirm_core::ttl::POLLEN_TTL_SECS,
                || regenschirm_core::provider::pollen(lat, lon),
            )
        },
        SnapshotPart::Pollen,
    );
    drop(tx);

    let deadline = Instant::now() + SNAPSHOT_FETCH_BUDGET;
    let mut inputs = SnapshotInputs::default();
    let mut got_current = false;
    let mut got_weather = false;
    let mut got_alerts = false;
    let mut got_rain = false;
    let mut got_storms = false;
    let mut got_air = false;
    let mut got_uv = false;
    let mut got_pollen = false;
    for _ in 0..8 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(SnapshotPart::Current(value)) => {
                inputs.current = value;
                got_current = true;
            }
            Ok(SnapshotPart::Weather(value)) => {
                inputs.weather = value;
                got_weather = true;
            }
            Ok(SnapshotPart::Alerts(value)) => {
                inputs.alerts = value;
                got_alerts = true;
            }
            Ok(SnapshotPart::Rain(value)) => {
                inputs.rain_nowcast = value;
                got_rain = true;
            }
            Ok(SnapshotPart::Storms(value)) => {
                inputs.storms = value;
                got_storms = true;
            }
            Ok(SnapshotPart::Air(value)) => {
                inputs.air = value;
                got_air = true;
            }
            Ok(SnapshotPart::Uv(value)) => {
                inputs.official_uv = value;
                got_uv = true;
            }
            Ok(SnapshotPart::Pollen(value)) => {
                inputs.pollen = value;
                got_pollen = true;
            }
            Err(_) => break,
        }
    }
    if !got_current {
        inputs.current = cache
            .load::<CurrentResponse>("current", lat, lon, crate::cache::MAX_AGE_SECS)
            .map(|(value, _)| value);
    }
    if !got_weather {
        inputs.weather = weather_keys.iter().find_map(|key| {
            cache
                .load::<WeatherResponse>(key, lat, lon, crate::cache::MAX_AGE_SECS)
                .map(|(value, _)| value)
        });
    }
    if !got_alerts && caps.warnings {
        inputs.alerts = regenschirm_core::provider::cached_alerts(
            cache,
            lat,
            lon,
            crate::cache::MAX_AGE_SECS,
        )
        .map(|(value, _)| value);
    }
    if !got_rain {
        inputs.rain_nowcast = cached_rain_nowcast(lat, lon);
    }
    if !got_storms {
        inputs.storms = cached_storms(lat, lon);
    }
    if !got_air {
        inputs.air = cache
            .load::<AirResponse>("air", lat, lon, crate::cache::MAX_AGE_SECS)
            .map(|(value, _)| value);
    }
    if !got_uv && regenschirm_core::provider::supports_official_uv(lat, lon) {
        inputs.official_uv = cache
            .load::<OfficialUvReport>("uv", lat, lon, crate::cache::MAX_AGE_SECS)
            .map(|(value, _)| value);
    }
    if !got_pollen && want_pollen {
        inputs.pollen = cache
            .load::<PollenReport>("pollen", lat, lon, crate::cache::MAX_AGE_SECS)
            .map(|(value, _)| value);
    }

    let snapshot = build_snapshot(
        lat,
        lon,
        place,
        inputs,
        show_state,
        &pollen_filter,
        now,
    );
    serde_json::to_string(&snapshot).map_err(|error| format!("serialize snapshot: {error}"))
}

fn fetch_ip_location() -> Result<String, String> {
    let (lat, lon, place) = regenschirm_core::location::ip_location()?;
    serde_json::to_string(&WidgetIpLocation { lat, lon, place })
        .map_err(|error| format!("serialize location: {error}"))
}

fn launch_app() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
}

fn string_array(params: &glib::Variant, index: usize) -> Vec<String> {
    params
        .child_value(index)
        .get::<Vec<String>>()
        .unwrap_or_default()
}

/// Exit after this much inactivity so D-Bus activation can restart a fresh
/// helper next time instead of keeping a process resident forever.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// In-flight request count; idle timeout only fires when it reaches zero.
static ACTIVE_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static LAST_ACTIVITY: OnceLock<Mutex<Instant>> = OnceLock::new();

fn activity_cell() -> &'static Mutex<Instant> {
    LAST_ACTIVITY.get_or_init(|| Mutex::new(Instant::now()))
}

fn touch_activity() {
    *activity_cell().lock().unwrap_or_else(|error| error.into_inner()) = Instant::now();
}

/// Keeps the D-Bus-activated helper alive while a worker request is in flight.
struct ActivityGuard;

impl ActivityGuard {
    fn begin() -> Self {
        ACTIVE_REQUESTS.fetch_add(1, Ordering::SeqCst);
        touch_activity();
        Self
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        ACTIVE_REQUESTS.fetch_sub(1, Ordering::SeqCst);
        touch_activity();
    }
}

fn idle_expired_at(active: usize, last: Instant, now: Instant) -> bool {
    active == 0 && now.saturating_duration_since(last) >= IDLE_TIMEOUT
}

fn idle_expired() -> bool {
    let last = *activity_cell().lock().unwrap_or_else(|error| error.into_inner());
    idle_expired_at(ACTIVE_REQUESTS.load(Ordering::SeqCst), last, Instant::now())
}

/// Handle synchronous search-provider methods; `GetResultMetas` is the only slow
/// one and is moved to a worker thread because it may fetch metadata.
fn handle_search_method(
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    touch_activity();
    let settings = Settings::new();
    match method {
        "GetInitialResultSet" => {
            let terms = string_array(params, 0);
            let ids = search_ids(&candidates(&settings), &terms);
            invocation.return_value(Some(&(ids,).to_variant()));
        }
        "GetSubsearchResultSet" => {
            let previous = string_array(params, 0);
            let terms = string_array(params, 1);
            let ids = subsearch_ids(&candidates(&settings), &previous, &terms);
            invocation.return_value(Some(&(ids,).to_variant()));
        }
        "GetResultMetas" => {
            // Network lookups and the units/clock-format portal read run on a
            // worker thread; a cold cache or slow portal never blocks D-Bus.
            let identifiers: Vec<String> = string_array(params, 0).into_iter().take(20).collect();
            let coverage = settings.string("radar-coverage");
            let guard = ActivityGuard::begin();
            glib::MainContext::default().spawn_local(async move {
                let _guard = guard;
                let value = gio::spawn_blocking(move || {
                    let settings = Settings::new();
                    let units = crate::units::from_settings(&settings);
                    // GNOME Shell's D-Bus timeout is 25 s; cap the whole batch
                    // instead of waiting 2.5 s per identifier.
                    let deadline = Instant::now() + Duration::from_millis(3000);
                    let metas: Vec<glib::VariantDict> = identifiers
                        .iter()
                        .map(|id| {
                            if Instant::now() < deadline {
                                meta_for(id, &units, &coverage)
                            } else {
                                let dict = glib::VariantDict::default();
                                dict.insert("id", id.to_string());
                                if let Some((_, _, name)) = parse_result_id(id) {
                                    dict.insert("name", name);
                                }
                                dict
                            }
                        })
                        .collect();
                    (metas,).to_variant()
                })
                .await
                .unwrap_or_else(|_| (Vec::<glib::VariantDict>::new(),).to_variant());
                invocation.return_value(Some(&value));
            });
        }
        "ActivateResult" => {
            // The SearchProvider contract: open the app at the chosen result,
            // not just somewhere. The running window follows city-* changes.
            if let Some((lat, lon, name)) = params.child_value(0).get::<String>()
                .and_then(|id| parse_result_id(&id))
            {
                // Clicking the current automatic-location result must not pin
                // the app to a manual city and disable automatic location.
                let is_current_auto = settings.string("location-mode") == "auto"
                    && read_widget_config()
                        .and_then(|cfg| cfg.lat.zip(cfg.lon))
                        .is_some_and(|(auto_lat, auto_lon)| {
                            (auto_lat - lat).abs() < 0.01 && (auto_lon - lon).abs() < 0.01
                        });
                if !is_current_auto {
                    settings.set_string("city-name", &name);
                    settings.set_double("city-lat", lat);
                    settings.set_double("city-lon", lon);
                    settings.set_string("location-mode", "city");
                }
            }
            launch_app();
            invocation.return_value(None);
        }
        "LaunchSearch" => {
            launch_app();
            invocation.return_value(None);
        }
        _ => {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                "unknown search provider method",
            );
        }
    }
}

/// Handle `WidgetData` methods: validate untrusted D-Bus coordinates, then run
/// network work under `ActivityGuard` with the reply sent from the main context.
fn handle_widget_method(
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    let guard = ActivityGuard::begin();
    match method {
        "GetSnapshot" => {
            let parsed = (
                params.child_value(0).get::<f64>(),
                params.child_value(1).get::<f64>(),
                params.child_value(2).get::<String>(),
            );
            let (lat, lon, place) = match parsed {
                (Some(lat), Some(lon), Some(place)) => (lat, lon, place),
                _ => {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "expected (dds)",
                    );
                    return;
                }
            };
            if let Err(error) = regenschirm_core::location::validate(lat, lon) {
                invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", &error);
                return;
            }
            glib::MainContext::default().spawn_local(async move {
                let _guard = guard;
                let result = gio::spawn_blocking(move || fetch_snapshot(lat, lon, &place)).await;
                match result {
                    Ok(Ok(json)) => invocation.return_value(Some(&(json,).to_variant())),
                    Ok(Err(error)) => {
                        invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", &error);
                    }
                    Err(_) => invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Failed",
                        "snapshot task failed",
                    ),
                }
            });
        }
        "GetIpLocation" => {
            glib::MainContext::default().spawn_local(async move {
                let _guard = guard;
                let result = gio::spawn_blocking(fetch_ip_location).await;
                match result {
                    Ok(Ok(json)) => invocation.return_value(Some(&(json,).to_variant())),
                    Ok(Err(error)) => {
                        invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", &error);
                    }
                    Err(_) => invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Failed",
                        "location task failed",
                    ),
                }
            });
        }
        _ => {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                "unknown widget data method",
            );
        }
    }
}

/// Register both interfaces on the same object path (the shell helper serves
/// search and widget calls over one connection and bus name).
fn register(conn: &gio::DBusConnection) -> Result<(), glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(INTERFACE_XML)?;
    let interface = node
        .lookup_interface(INTERFACE)
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "interface missing"))?;
    conn.register_object(OBJECT_PATH, &interface)
        .method_call(|_conn, _sender, _path, _iface, method, params, invocation| {
            handle_search_method(method, &params, invocation);
        })
        .build()?;
    let widget_node = gio::DBusNodeInfo::for_xml(WIDGET_INTERFACE_XML)?;
    let widget_interface = widget_node
        .lookup_interface(WIDGET_INTERFACE)
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "widget interface missing"))?;
    conn.register_object(OBJECT_PATH, &widget_interface)
        .method_call(|_conn, _sender, _path, _iface, method, params, invocation| {
            handle_widget_method(method, &params, invocation);
        })
        .build()?;
    Ok(())
}

/// Runs the D-Bus search provider and widget data service until the bus name
/// is lost or the process has been idle long enough to be D-Bus-activated again.
pub fn run() -> glib::ExitCode {
    let conn = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("regenschirm: search provider could not connect to D-Bus: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    if let Err(error) = register(&conn) {
        eprintln!("regenschirm: could not register search provider: {error}");
        return glib::ExitCode::FAILURE;
    }
    touch_activity();
    let main_loop = glib::MainLoop::new(None, false);
    let loop_idle = main_loop.clone();
    glib::timeout_add_seconds_local(5, move || {
        if idle_expired() {
            loop_idle.quit();
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    let loop_lost = main_loop.clone();
    let _owner = gio::bus_own_name_on_connection(
        &conn,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        move |_, _| loop_lost.quit(),
    );
    main_loop.run();
    glib::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_candidates() -> Vec<Candidate> {
        vec![
            Candidate { name: "Berlin".into(), lat: 52.52, lon: 13.405 },
            Candidate { name: "München".into(), lat: 48.137, lon: 11.576 },
            Candidate { name: "Wien".into(), lat: 48.208, lon: 16.373 },
        ]
    }

    #[test]
    fn search_matches_names_accent_folded_and_limits_to_three() {
        let c = sample_candidates();
        let terms = |s: &str| vec![s.to_string()];
        assert_eq!(search_ids(&c, &terms("ber")).len(), 1);
        assert_eq!(search_ids(&c, &terms("munchen")).len(), 1);
        assert_eq!(search_ids(&c, &terms("MÜNCHEN")).len(), 1);
        assert_eq!(search_ids(&c, &terms("wien")).len(), 1);
        assert!(search_ids(&c, &terms("zzz")).is_empty());
        // Keyword returns the current (first) place; combined terms still filter.
        let weather_ids = search_ids(&c, &terms("weather"));
        assert_eq!(weather_ids, vec![result_id(&c[0])]);
        assert_eq!(search_ids(&c, &vec!["berlin".into(), "weather".into()]), vec![result_id(&c[0])]);
        // The localized app names and accented keywords are accepted too.
        for keyword in ["umbrella", "paraguas", "parapluie", "paraply", "sateenvarjo", "parasol"] {
            assert_eq!(search_ids(&c, &terms(keyword)), vec![result_id(&c[0])], "{keyword}");
        }
        // Accented keywords are folded like the search terms.
        for keyword in ["sää", "väder", "vær", "prévisions"] {
            assert_eq!(search_ids(&c, &terms(keyword)), vec![result_id(&c[0])], "{keyword}");
        }
        let more = vec![
            Candidate { name: "København".into(), lat: 55.676, lon: 12.568 },
            Candidate { name: "Gdańsk".into(), lat: 54.352, lon: 18.646 },
            Candidate { name: "Łódź".into(), lat: 51.759, lon: 19.457 },
        ];
        assert_eq!(search_ids(&more, &terms("kobenhavn")), vec![result_id(&more[0])]);
        assert_eq!(search_ids(&more, &terms("gdansk")), vec![result_id(&more[1])]);
        assert_eq!(search_ids(&more, &terms("lodz")), vec![result_id(&more[2])]);
        let east = vec![
            Candidate { name: "Český Krumlov".into(), lat: 48.812, lon: 14.317 },
            Candidate { name: "Žilina".into(), lat: 49.223, lon: 18.739 },
            Candidate { name: "İstanbul".into(), lat: 41.008, lon: 28.978 },
            Candidate { name: "Győr".into(), lat: 47.687, lon: 17.650 },
        ];
        assert_eq!(search_ids(&east, &terms("cesky")), vec![result_id(&east[0])]);
        assert_eq!(search_ids(&east, &terms("zilina")), vec![result_id(&east[1])]);
        assert_eq!(search_ids(&east, &terms("istanbul")), vec![result_id(&east[2])]);
        assert_eq!(search_ids(&east, &terms("gyor")), vec![result_id(&east[3])]);
    }

    #[test]
    fn result_id_round_trips_and_subsearch_only_narrows() {
        let c = sample_candidates();
        let id = result_id(&c[1]);
        let (lat, _lon, name) = parse_result_id(&id).unwrap();
        assert!((lat - 48.137).abs() < 0.001);
        assert_eq!(name, "München");
        // Ids from D-Bus callers with bad coordinates are rejected.
        assert!(parse_result_id("NaN|13.4|x").is_none());
        assert!(parse_result_id("52.5|999|x").is_none());
        assert!(parse_result_id("52.5|inf|x").is_none());
        let previous = vec![result_id(&c[0]), result_id(&c[1])];
        let sub = subsearch_ids(&c, &previous, &["ber".into()]);
        assert_eq!(sub, vec![result_id(&c[0])]);
        assert!(subsearch_ids(&c, &previous, &["wien".into()]).is_empty());
    }

    #[test]
    fn meta_description_combines_temperature_condition_and_nowcast() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let current = regenschirm_core::api::CurrentWeather {
            timestamp: "2026-12-15T12:00:00+01:00".into(),
            source_id: None,
            icon: Some("rain".into()),
            condition: Some("rain".into()),
            temperature: Some(7.4),
            dew_point: None,
            relative_humidity: None,
            pressure_msl: None,
            visibility: None,
            cloud_cover: None,
            precipitation_60: None,
            sunshine_60: None,
            solar_60: None,
            wind_speed_10: None,
            wind_direction_10: None,
            wind_gust_speed_10: None,
        };
        let text = meta_text(Some(&current), Some("Raining · until about 15:10"), &units);
        assert!(text.contains("7.4 °C"), "{text}");
        assert!(text.contains("Rain"), "{text}");
        assert!(text.contains("until about 15:10"), "{text}");
        assert_eq!(meta_text(None, None, &units), "");
    }

    fn utc(stamp: &str) -> DateTime<Utc> {
        regenschirm_core::api::parse_ts(stamp)
            .unwrap_or_else(|| panic!("valid timestamp {stamp}"))
            .with_timezone(&Utc)
    }

    #[test]
    fn widget_snapshot_serializes_dwd_fixture() {
        let now = utc("2026-11-23T09:15:00+01:00");
        let current: CurrentResponse =
            serde_json::from_str(include_str!("../tests/fixtures/current_weather.json")).unwrap();
        let weather: WeatherResponse =
            serde_json::from_str(include_str!("../tests/fixtures/weather.json")).unwrap();
        let mut alerts: AlertsResponse =
            serde_json::from_str(include_str!("../tests/fixtures/alerts.json")).unwrap();
        let air: AirResponse =
            serde_json::from_str(include_str!("../tests/fixtures/air.json")).unwrap();
        let mut civil = alerts.alerts[0].clone();
        civil.id = 9_999;
        civil.source = regenschirm_core::api::AlertSource::Nina;
        civil.expires = Some("2026-11-23T12:00:00+01:00".into());
        civil.event_de = Some("Zivilschutzwarnung".into());
        civil.event_en = Some("Civil warning".into());
        alerts.alerts.push(civil);
        let mut cancelled = alerts.alerts[0].clone();
        cancelled.id = 10_000;
        cancelled.is_cancel = true;
        cancelled.expires = Some("2026-11-23T12:00:00+01:00".into());
        alerts.alerts.push(cancelled);

        let bucket = regenschirm_core::storms::bucket_epoch(now.timestamp());
        let storms = StormData::from_parts(
            BTreeMap::from([(
                bucket,
                vec![regenschirm_core::storms::StormCell::point(52.52, 13.405)],
            )]),
            BTreeMap::new(),
        );
        let pollen = PollenReport {
            last_update: "2026-11-23 11:00 Uhr".into(),
            region: "Brandenburg und Berlin".into(),
            partregion: String::new(),
            series: vec![
                (
                    PollenKind::Birke,
                    regenschirm_core::pollen::PollenSeries {
                        today: Some(PollenLevel::ModerateToHigh),
                        tomorrow: None,
                        dayafter: None,
                    },
                ),
                (
                    PollenKind::Graeser,
                    regenschirm_core::pollen::PollenSeries {
                        today: Some(PollenLevel::High),
                        tomorrow: None,
                        dayafter: None,
                    },
                ),
            ],
            source: None,
        };
        let inputs = SnapshotInputs {
            current: Some(current),
            weather: Some(weather),
            alerts: Some(alerts),
            rain_nowcast: Some(Nowcast::Starting {
                starts_in_min: 5,
                ends_at: Some(regenschirm_core::api::parse_ts("2026-11-23T09:40:00+01:00").unwrap()),
            }),
            storms: Some(storms),
            air: Some(air),
            official_uv: Some(OfficialUvReport {
                last_update: "2026-11-23T07:30:00".into(),
                forecast_day: "2026-11-23".into(),
                station: "Berlin".into(),
                today: 2,
                tomorrow: Some(3),
                dayafter: Some(4),
            }),
            pollen: Some(pollen),
        };
        let snapshot = build_snapshot(
            52.52,
            13.405,
            "",
            inputs,
            true,
            &["Birke".into()],
            now,
        );

        assert_eq!(snapshot.provider, "dwd");
        assert_eq!(snapshot.place, "Berl. - Mitte, Berlin");
        assert_eq!(snapshot.updated_ms, now.timestamp_millis());
        let cur = snapshot.current.as_ref().expect("current weather");
        assert_eq!(cur.temperature, Some(2.5));
        assert_eq!(cur.icon.as_deref(), Some("cloudy"));
        assert_eq!(cur.condition.as_deref(), Some("dry"));
        assert_eq!(cur.wind_speed, Some(21.2));
        assert_eq!(cur.wind_direction, Some(310.0));
        assert_eq!(cur.wind_gust, Some(29.5));
        assert!(snapshot.hourly_5h.len() >= 6, "hourly looks ahead beyond 5 hours");
        assert_eq!(snapshot.hourly_5h[0].timestamp, "2026-11-23T10:00:00+01:00");
        assert!(snapshot.tmin_24h.is_some() && snapshot.tmax_24h.is_some());
        assert!(snapshot.tmin_24h <= snapshot.tmax_24h);
        assert_eq!(snapshot.alerts.len(), 2);
        assert!(snapshot.alerts[0].civil);
        assert_eq!(snapshot.alerts[0].event_en.as_deref(), Some("Civil warning"));
        assert_eq!(snapshot.alerts[1].severity.as_deref(), Some("minor"));
        assert_eq!(
            snapshot.rain_nowcast.as_ref().map(|nc| nc.state.as_str()),
            Some("starting")
        );
        assert_eq!(
            snapshot.rain_nowcast.as_ref().and_then(|nc| nc.starts_in_min),
            Some(5)
        );
        assert_eq!(
            snapshot.rain_nowcast.as_ref().and_then(|nc| nc.ends_at_ms),
            Some(regenschirm_core::api::parse_ts("2026-11-23T09:40:00+01:00").unwrap().timestamp_millis())
        );
        assert_eq!(
            snapshot.storm_nowcast.as_ref().map(|nc| nc.state.as_str()),
            Some("active")
        );
        assert!(snapshot.sun.sunrise.is_some() && snapshot.sun.sunset.is_some());
        assert_eq!(snapshot.uv_current, Some(0));
        assert_eq!(snapshot.uv_peak, Some(2));
        assert_eq!(snapshot.aqi, Some(18.0));
        assert_eq!(
            snapshot.pollen,
            Some(WidgetPollen { kind: "Birke".into(), level: "moderate-high".into() })
        );

        let json = serde_json::to_string(&snapshot).expect("serialize snapshot");
        let round: WidgetSnapshot = serde_json::from_str(&json).expect("parse snapshot");
        assert_eq!(round, snapshot);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for key in [
            "provider", "place", "updated_ms", "current", "tmin_24h", "tmax_24h",
            "hourly_5h", "alerts", "rain_nowcast", "storm_nowcast", "sun",
            "uv_current", "uv_peak", "aqi", "pollen",
        ] {
            assert!(value.get(key).is_some(), "missing snapshot key {key}");
        }
        assert_eq!(value["provider"], "dwd");
    }

    #[test]
    fn widget_snapshot_geosphere_carries_warnings_and_rain_nowcast() {
        let now = utc("2026-12-13T14:10:00+01:00");
        let inputs = SnapshotInputs {
            current: Some(serde_json::from_value(serde_json::json!({
                "weather": {
                    "timestamp": "2026-12-13T14:00:00+01:00",
                    "temperature": 1.8,
                    "icon": "snow",
                    "condition": "snow",
                    "wind_speed_10": 10.0,
                    "wind_direction_10": 45.0,
                    "wind_gust_speed_10": 20.0
                },
                "sources": []
            })).unwrap()),
            weather: Some(serde_json::from_value(serde_json::json!({
                "weather": [
                    {"timestamp": "2026-12-13T15:00:00+01:00", "temperature": 0.4, "icon": "snow", "condition": "snow"},
                    {"timestamp": "2026-12-13T16:00:00+01:00", "temperature": -0.2, "icon": "snow", "condition": "snow"}
                ]
            })).unwrap()),
            alerts: Some(serde_json::from_value(serde_json::json!({
                "alerts": [{
                    "id": 42,
                    "onset": "2026-12-13T12:00:00+01:00",
                    "expires": "2026-12-13T18:00:00+01:00",
                    "severity": "moderate",
                    "event_de": "Schneefall",
                    "event_en": "Snowfall",
                    "headline_en": "Snow warning",
                    "source": "Dwd",
                    "is_civil": false
                }]
            })).unwrap()),
            rain_nowcast: Some(Nowcast::Starting {
                starts_in_min: 10,
                ends_at: Some(regenschirm_core::api::parse_ts("2026-12-13T14:40:00+01:00").unwrap()),
            }),
            ..SnapshotInputs::default()
        };
        let snapshot = build_snapshot(
            48.208,
            16.373,
            "Wien",
            inputs,
            false,
            &[],
            now,
        );
        assert_eq!(snapshot.provider, "geosphere");
        assert_eq!(snapshot.place, "Wien");
        assert_eq!(snapshot.alerts.len(), 1);
        assert!(!snapshot.alerts[0].civil);
        assert_eq!(snapshot.alerts[0].event_en.as_deref(), Some("Snowfall"));
        assert_eq!(
            snapshot.rain_nowcast.as_ref().map(|nc| nc.state.as_str()),
            Some("starting")
        );
        assert_eq!(snapshot.tmin_24h, Some(-0.2));
        assert_eq!(snapshot.tmax_24h, Some(0.4));
        assert!(snapshot.storm_nowcast.is_none());
        assert!(snapshot.pollen.is_none());
        let json = serde_json::to_string(&snapshot).unwrap();
        let round: WidgetSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(round, snapshot);
    }

    #[test]
    fn widget_snapshot_open_meteo_uses_air_uv_fallback() {
        let now = utc("2026-06-21T14:30:00+02:00");
        let inputs = SnapshotInputs {
            current: Some(serde_json::from_value(serde_json::json!({
                "weather": {
                    "timestamp": "2026-06-21T14:00:00+02:00",
                    "temperature": 24.1,
                    "icon": "partly-cloudy-day",
                    "condition": "dry",
                    "wind_speed_10": 12.6,
                    "wind_direction_10": 270.0,
                    "wind_gust_speed_10": 28.0
                },
                "sources": []
            })).unwrap()),
            weather: Some(serde_json::from_value(serde_json::json!({
                "weather": [
                    {"timestamp": "2026-06-21T15:00:00+02:00", "temperature": 25.0, "icon": "partly-cloudy-day", "condition": "dry", "precipitation_probability": 5.0},
                    {"timestamp": "2026-06-21T16:00:00+02:00", "temperature": 25.4, "icon": "rain", "condition": "rain", "precipitation_probability": 10.0}
                ]
            })).unwrap()),
            air: Some(serde_json::from_value(serde_json::json!({
                "current": {"european_aqi": 52.0, "uv_index": 4.2},
                "hourly": {
                    "time": ["2026-06-21T06:00", "2026-06-21T13:00"],
                    "uv_index": [1.0, 7.2]
                }
            })).unwrap()),
            ..SnapshotInputs::default()
        };
        let snapshot = build_snapshot(
            48.85,
            2.35,
            "Paris",
            inputs,
            false,
            &[],
            now,
        );
        assert_eq!(snapshot.provider, "openmeteo");
        assert_eq!(snapshot.place, "Paris");
        assert!(snapshot.alerts.is_empty());
        assert!(snapshot.rain_nowcast.is_none());
        assert!(snapshot.storm_nowcast.is_none());
        assert_eq!(snapshot.uv_current, Some(4));
        assert_eq!(snapshot.uv_peak, Some(7));
        assert_eq!(snapshot.aqi, Some(52.0));
        assert_eq!(snapshot.hourly_5h.len(), 2);
        assert!(snapshot.sun.sunrise.is_some() && snapshot.sun.sunset.is_some());
        let json = serde_json::to_string(&snapshot).unwrap();
        let round: WidgetSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(round, snapshot);
    }

    #[test]
    fn widget_snapshot_carries_aqhi_only_when_present() {
        let now = utc("2026-06-21T14:30:00+02:00");
        let with_aqhi = SnapshotInputs {
            air: Some(serde_json::from_value(serde_json::json!({
                "current": {"aqhi": 7.4}
            })).unwrap()),
            ..SnapshotInputs::default()
        };
        let snapshot = build_snapshot(52.52, 13.405, "Berlin", with_aqhi, false, &[], now);
        assert_eq!(snapshot.aqhi, Some(7.4));
        let value = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(value["aqhi"], 7.4);

        let without_aqhi = SnapshotInputs {
            air: Some(serde_json::from_value(serde_json::json!({
                "current": {}
            })).unwrap()),
            ..SnapshotInputs::default()
        };
        let snapshot = build_snapshot(52.52, 13.405, "Berlin", without_aqhi, false, &[], now);
        assert_eq!(snapshot.aqhi, None);
        let value = serde_json::to_value(&snapshot).unwrap();
        assert!(value.get("aqhi").is_none());
    }

    #[test]
    fn widget_nowcast_cache_ages_relative_minutes() {
        let starting = Nowcast::Starting { starts_in_min: 20, ends_at: None };
        assert_eq!(
            age_nowcast(starting, Duration::from_secs(180)),
            Nowcast::Starting { starts_in_min: 17, ends_at: None }
        );
        assert_eq!(
            age_nowcast(starting, Duration::from_secs(3600)),
            Nowcast::Starting { starts_in_min: 0, ends_at: None }
        );
        assert_eq!(age_nowcast(Nowcast::Dry, Duration::from_secs(600)), Nowcast::Dry);
    }

    #[test]
    fn idle_timeout_requires_no_active_request() {
        let start = Instant::now();
        assert!(!idle_expired_at(0, start, start + IDLE_TIMEOUT - Duration::from_secs(1)));
        assert!(idle_expired_at(0, start, start + IDLE_TIMEOUT));
        assert!(!idle_expired_at(1, start, start + IDLE_TIMEOUT * 2));
        let guard = ActivityGuard::begin();
        assert!(ACTIVE_REQUESTS.load(Ordering::SeqCst) >= 1);
        drop(guard);
        assert!(!idle_expired());
    }

    #[test]
    fn optional_cache_does_not_write_or_trust_null_entries() {
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-widget-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cache = crate::cache::Cache::new(dir.clone());
        assert_eq!(
            load_or_fetch_opt::<u8>(&cache, "uv", 1.0, 2.0, 60, || Ok(Some(4))),
            Some(4)
        );
        assert_eq!(cache.load::<u8>("uv", 1.0, 2.0, 60).map(|(v, _)| v), Some(4));
        assert_eq!(
            load_or_fetch_opt::<u8>(&cache, "pollen", 1.0, 2.0, 60, || Ok(None)),
            None
        );
        assert!(cache.load::<u8>("pollen", 1.0, 2.0, 60).is_none());

        let stale_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(120);
        let data_dir = cache.data_dir();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("uv_1.00_2.00.json"),
            format!(r#"{{"saved_at":{stale_at},"data":7}}"#),
        )
        .unwrap();
        // An explicit empty upstream answer must hide old data, while a network
        // error may still show the stale answer for offline use.
        assert_eq!(load_or_fetch_opt::<u8>(&cache, "uv", 1.0, 2.0, 60, || Ok(None)), None);
        assert_eq!(
            load_or_fetch_opt::<u8>(&cache, "uv", 1.0, 2.0, 60, || Err("offline".into())),
            Some(7)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dbus_search_provider_answers_on_a_private_bus() {
        // Tests run before the Flatpak build installs the schema into /app;
        // use the build-script-staged schema and an in-memory GSettings store.
        if let Some(dir) = option_env!("REGENSCHIRM_DEV_SCHEMA_DIR") {
            unsafe {
                std::env::set_var("GSETTINGS_SCHEMA_DIR", dir);
                std::env::set_var("GSETTINGS_BACKEND", "memory");
            }
        }
        let bus = gio::TestDBus::new(gio::TestDBusFlags::empty());
        bus.up();
        let main_loop = glib::MainLoop::new(None, false);
        let server_loop = main_loop.clone();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .expect("server session bus");
            register(&conn).expect("register search provider");
            tx.send(conn.unique_name().expect("unique name").to_string()).unwrap();
            server_loop.run();
        });
        let destination = rx.recv_timeout(Duration::from_secs(5)).expect("server ready");
        let caller = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .expect("caller session bus");
        let results = caller
            .call_sync(
                Some(&destination),
                OBJECT_PATH,
                INTERFACE,
                "GetInitialResultSet",
                Some(&(vec!["zzzz_no_match".to_string()],).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .expect("GetInitialResultSet reply");
        let ids: Vec<String> = results.child_value(0).get().unwrap_or_default();
        assert!(ids.is_empty());
        let metas = caller
            .call_sync(
                Some(&destination),
                OBJECT_PATH,
                INTERFACE,
                "GetResultMetas",
                Some(&(Vec::<String>::new(),).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .expect("GetResultMetas reply");
        let metas: Vec<glib::VariantDict> = metas.child_value(0).get().unwrap_or_default();
        assert!(metas.is_empty());
        let unknown = caller.call_sync(
            Some(&destination),
            OBJECT_PATH,
            INTERFACE,
            "NoSuchMethod",
            None,
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        );
        assert!(unknown.is_err());
        let invalid = caller.call_sync(
            Some(&destination),
            OBJECT_PATH,
            WIDGET_INTERFACE,
            "GetSnapshot",
            Some(&(999.0_f64, 13.4_f64, "x").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        );
        assert!(invalid.is_err(), "out-of-range latitude must be a D-Bus error");
        let nan = caller.call_sync(
            Some(&destination),
            OBJECT_PATH,
            WIDGET_INTERFACE,
            "GetSnapshot",
            Some(&(f64::NAN, 13.4_f64, "x").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        );
        assert!(nan.is_err(), "NaN latitude must be a D-Bus error");
        drop(caller);
        main_loop.quit();
        server.join().unwrap();
        drop(main_loop);
        bus.down();
    }
}
