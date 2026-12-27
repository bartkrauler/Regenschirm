//! Location: automatic via the XDG location portal, manual via Nominatim search,
//! IP fallback and reverse geocoding, plus saved-place helpers.
//!
//! Nominatim calls are throttled process-wide to at most one request per
//! second. Reverse geocodes are cached in memory (24 h, 128 entries max) and
//! on disk under rounded coordinates plus language; `ResolvedPlace` formatting
//! stays provider-independent.

use crate::api::ApiResult;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Result of a location lookup. `ip` marks the approximate IP fallback.
#[derive(Debug, Clone)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub city: Option<String>,
    pub ip: bool,
}

pub fn validate(lat: f64, lon: f64) -> Result<(), String> {
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Ok(())
    } else {
        Err("invalid coordinates".into())
    }
}

#[derive(Deserialize)]
struct IpWhoIs {
    success: bool,
    latitude: Option<f64>,
    longitude: Option<f64>,
    city: Option<String>,
}

/// Approximate location from the public IP (only when the portal fails).
pub fn ip_location() -> ApiResult<(f64, f64, Option<String>)> {
    let mut resp = crate::api::http_agent()
        .get("https://ipwho.is/")
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .map_err(|e| format!("ip location: {e}"))?;
    let body = resp.body_mut().with_config().limit(64 * 1024).read_to_string().map_err(|e| format!("ip location read: {e}"))?;
    let r: IpWhoIs = serde_json::from_str(&body).map_err(|e| format!("ip location parse: {e}"))?;
    if !r.success { return Err("ip location unavailable".into()); }
    let (lat, lon) = (
        r.latitude.ok_or("ip location has no latitude")?,
        r.longitude.ok_or("ip location has no longitude")?,
    );
    validate(lat, lon)?;
    Ok((lat, lon, r.city))
}

#[derive(Debug, Clone)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Deserialize)]
struct NomResult {
    #[serde(default)]
    name: Option<String>,
    display_name: String,
    lat: String,
    lon: String,
    #[serde(default)]
    address: Option<NomAddress>,
}

#[derive(Deserialize)]
struct NomReverseResult {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    address: Option<NomAddress>,
}

#[derive(Deserialize, Default)]
struct NomAddress {
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    town: Option<String>,
    #[serde(default)]
    village: Option<String>,
    #[serde(default)]
    municipality: Option<String>,
    #[serde(default)]
    hamlet: Option<String>,
    #[serde(default)]
    locality: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    province: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    country_code: Option<String>,
}

/// Resolved main-place name plus region/state and country, independent of any
/// weather provider. Cached on disk keyed by rounded coordinates and language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPlace {
    pub city: String,
    pub state: Option<String>,
    pub country: Option<String>,
    pub country_code: Option<String>,
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Main locality of an address (never a suburb or city district).
fn main_city_from_address(
    address: Option<&NomAddress>,
    fallback_name: Option<&str>,
    display_name: &str,
) -> String {
    if let Some(a) = address {
        for candidate in [
            &a.city, &a.town, &a.village, &a.municipality, &a.hamlet, &a.locality,
        ] {
            if let Some(city) = non_empty(candidate.as_deref()) {
                return city;
            }
        }
    }
    if let Some(name) = non_empty(fallback_name) {
        return name;
    }
    display_name
        .split(',')
        .next()
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// Region/state of an address, dropping duplicates of the city name.
fn region_from_address(address: Option<&NomAddress>, city: &str) -> Option<String> {
    let a = address?;
    for candidate in [&a.state, &a.province, &a.region] {
        if let Some(region) = non_empty(candidate.as_deref()) {
            if !region.eq_ignore_ascii_case(city) {
                return Some(region);
            }
        }
    }
    None
}

/// Country of an address, dropping duplicates of city or region.
fn country_from_address(
    address: Option<&NomAddress>,
    city: &str,
    state: Option<&str>,
) -> Option<String> {
    let a = address?;
    let country = non_empty(a.country.as_deref())?;
    if country.eq_ignore_ascii_case(city) {
        return None;
    }
    if state.is_some_and(|st| st.eq_ignore_ascii_case(&country)) {
        return None;
    }
    Some(country)
}

/// City plus state/region and country when Nominatim knows them. The country
/// is kept for every country; display preferences decide what is hidden.
fn format_nominatim_place(
    name: Option<&str>,
    display_name: &str,
    address: Option<&NomAddress>,
) -> String {
    let city = main_city_from_address(address, name, display_name);
    if city.is_empty() {
        return String::new();
    }
    let state = region_from_address(address, &city);
    let country = country_from_address(address, &city, state.as_deref());
    let mut parts = vec![city];
    if let Some(state) = state {
        parts.push(state);
    }
    if let Some(country) = country {
        parts.push(country);
    }
    parts.join(", ")
}

/// Every German federal state in German and English spelling.
fn is_german_state(name: &str) -> bool {
    const STATES: [&str; 32] = [
        "Baden-Württemberg", "Bayern", "Bavaria", "Berlin", "Brandenburg", "Bremen",
        "Hamburg", "Hessen", "Hesse", "Mecklenburg-Vorpommern",
        "Mecklenburg-Western Pomerania", "Niedersachsen", "Lower Saxony",
        "Nordrhein-Westfalen", "North Rhine-Westphalia", "Rheinland-Pfalz",
        "Rhineland-Palatinate", "Saarland", "Sachsen", "Saxony", "Sachsen-Anhalt",
        "Saxony-Anhalt", "Schleswig-Holstein", "Thüringen", "Thuringia",
        // City-states and the two remaining official variants.
        "Freie Hansestadt Bremen", "Freie und Hansestadt Hamburg",
        "Land Berlin", "Freistaat Bayern", "Freistaat Sachsen",
        "Freistaat Thüringen", "Freistaat Sachsen-Anhalt",
    ];
    STATES.iter().any(|s| s.eq_ignore_ascii_case(name))
}

/// Split a stored place string into `(city, state, country)`.
fn split_stored_place(
    raw: &str,
    state_hint: Option<&str>,
    country_hint: Option<&str>,
) -> Option<(String, Option<String>, Option<String>)> {
    let parts: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    // Postal codes (5 ASCII digits) are never part of the display name.
    let parts: Vec<&str> = parts
        .into_iter()
        .filter(|s| !(s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit())))
        .collect();
    let city = (*parts.first()?).to_string();
    if city.is_empty() {
        return None;
    }
    let (state, country) = match parts.len() {
        1 => (
            non_empty(state_hint),
            non_empty(country_hint),
        ),
        2 => {
            // Old stored German entries lack the country ("Bielefeld, Nordrhein-Westfalen").
            if is_german_state(parts[1]) {
                (Some(parts[1].to_string()), non_empty(country_hint))
            } else {
                (non_empty(state_hint), Some(parts[1].to_string()))
            }
        }
        _ => (
            Some(parts[parts.len() - 2].to_string()),
            Some(parts[parts.len() - 1].to_string()),
        ),
    };
    Some((city, state, country))
}

/// Display name for a stored place. Drops postal codes and intermediate
/// districts/counties for every country; the state/region is shown only when
/// `show_state` is on and the country only when `show_country` is on.
pub fn format_place(
    raw: &str,
    state_hint: Option<&str>,
    country_hint: Option<&str>,
    show_state: bool,
    show_country: bool,
) -> String {
    let Some((city, state, country)) = split_stored_place(raw, state_hint, country_hint) else {
        return String::new();
    };
    let state = state.filter(|s| !s.eq_ignore_ascii_case(&city));
    let country = country.filter(|c| {
        !c.eq_ignore_ascii_case(&city)
            && state.as_deref().is_none_or(|st| !st.eq_ignore_ascii_case(c))
    });
    let mut out = vec![city];
    if show_state {
        if let Some(state) = state {
            out.push(state);
        }
    }
    if show_country {
        if let Some(country) = country {
            out.push(country);
        }
    }
    out.join(", ")
}

/// Strip administrative prefixes and directional district suffixes from a DWD
/// warning-cell name, e.g. "Bielefeld-Nordost" -> "Bielefeld". Only used as an
/// offline last resort when reverse geocoding is unavailable.
pub fn clean_area_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // "Bielefeld - Mitte" / "Bielefeld - Ost"
    let mut name = trimmed.split(" - ").next().unwrap_or(trimmed).trim().to_string();
    // Only bare dashes, not the first character.
    if let Some((head, tail)) = name.rsplit_once('-') {
        let tail = tail.trim();
        if !head.trim().is_empty() && is_direction_suffix(tail) {
            let candidate = head.trim();
            if candidate.chars().count() >= 3 {
                name = candidate.to_string();
            }
        }
    }
    // "Bielefeld Nord-Ost" / "Bielefeld Mitte"
    for suffix in [
        " Nord-Ost", " Nord-West", " Süd-Ost", " Süd-West", " Nord", " Süd", " Ost",
        " West", " Mitte",
    ] {
        if name.len() > suffix.len() + 3
            && name.to_lowercase().ends_with(&suffix.to_lowercase())
        {
            name.truncate(name.len() - suffix.len());
            name = name.trim().to_string();
            break;
        }
    }
    for prefix in ["Stadt ", "Hansestadt ", "Gemeinde "] {
        if name.len() > prefix.len() + 1
            && name.to_lowercase().starts_with(&prefix.to_lowercase())
        {
            name = name[prefix.len()..].trim().to_string();
            break;
        }
    }
    name
}

fn is_direction_suffix(part: &str) -> bool {
    matches!(
        part.to_lowercase().as_str(),
        "nordost" | "nordwest" | "südost" | "suedost" | "südwest" | "suedwest"
            | "nord" | "süd" | "sued" | "ost" | "west" | "mitte"
    )
}

/// Shared Nominatim throttle state: at most one request per second.
static LAST_SEARCH: Mutex<Option<Instant>> = Mutex::new(None);

fn throttle_wait(last: Option<Instant>, now: Instant) -> Duration {
    last.map(|t| t + Duration::from_secs(1))
        .map(|ready| ready.saturating_duration_since(now))
        .unwrap_or_default()
}

fn wait_nominatim_throttle() {
    // Hold the mutex while sleeping so concurrent callers queue up instead of
    // all waking at the same deadline.
    let mut guard = LAST_SEARCH.lock().unwrap();
    let wait = throttle_wait(*guard, Instant::now());
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
    *guard = Some(Instant::now());
}

/// Blocking city search (run on a worker thread). Only called on Enter, never
/// per keystroke, and throttled to Nominatim's 1-second minimum between requests.
pub fn search_city(query: &str, lang: &str) -> ApiResult<Vec<Place>> {
    wait_nominatim_throttle();
    let mut resp = crate::api::http_agent()
        .get("https://nominatim.openstreetmap.org/search")
        .config()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .query("q", query)
        .query("format", "jsonv2")
        .query("addressdetails", "1")
        .query("limit", "5")
        .query("accept-language", lang)
        .call().map_err(|e| format!("search failed: {e}"))?;
    let body = resp.body_mut().with_config().limit(256 * 1024).read_to_string().map_err(|e| format!("read: {e}"))?;
    let results: Vec<NomResult> = serde_json::from_str(&body).map_err(|e| format!("parse: {e}"))?;

    let mut places = Vec::new();
    for r in results {
        let (Ok(lat), Ok(lon)) = (r.lat.parse::<f64>(), r.lon.parse::<f64>()) else { continue };
        if validate(lat, lon).is_ok() {
            places.push(Place {
                name: format_nominatim_place(r.name.as_deref(), &r.display_name, r.address.as_ref()),
                lat,
                lon,
            });
        }
    }
    Ok(places)
}



/// Parse a Nominatim reverse-geocode response into a main place name.
fn parse_reverse_geocode(body: &str) -> ApiResult<ResolvedPlace> {
    let r: NomReverseResult =
        serde_json::from_str(body).map_err(|e| format!("parse reverse geocode: {e}"))?;
    let city = main_city_from_address(r.address.as_ref(), None, &r.display_name);
    if city.is_empty() {
        return Err("no place name from reverse geocode".into());
    }
    let state = region_from_address(r.address.as_ref(), &city);
    let country = country_from_address(r.address.as_ref(), &city, state.as_deref());
    let country_code = r
        .address
        .as_ref()
        .and_then(|a| a.country_code.as_deref())
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| c.to_lowercase());
    Ok(ResolvedPlace { city, state, country, country_code })
}

/// Provider-independent reverse geocode via Nominatim at city zoom.
pub fn reverse_geocode(lat: f64, lon: f64, lang: &str) -> ApiResult<ResolvedPlace> {
    let mut resp = crate::api::http_agent()
        .get("https://nominatim.openstreetmap.org/reverse")
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .query("lat", lat.to_string())
        .query("lon", lon.to_string())
        .query("format", "jsonv2")
        .query("addressdetails", "1")
        .query("zoom", "14")
        .query("accept-language", lang)
        .call()
        .map_err(|e| format!("reverse geocode failed: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_to_string()
        .map_err(|e| format!("reverse geocode read: {e}"))?;
    parse_reverse_geocode(&body)
}

/// In-memory reverse-geocode cache: 24 h TTL, cleared wholesale at 128 entries.
static PLACE_CACHE: OnceLock<Mutex<HashMap<(i64, i64, String), (Instant, ResolvedPlace)>>> =
    OnceLock::new();

/// Key at ~1 km precision plus language, matching the disk entry resolution.
fn place_cache_key(lat: f64, lon: f64, lang: &str) -> (i64, i64, String) {
    (
        (lat * 100.0).round() as i64,
        (lon * 100.0).round() as i64,
        lang.to_string(),
    )
}

fn cached_place_memory(lat: f64, lon: f64, lang: &str) -> Option<ResolvedPlace> {
    let key = place_cache_key(lat, lon, lang);
    let cache = PLACE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let guard = cache.lock().unwrap();
    guard.get(&key).and_then(|(at, place)| {
        (at.elapsed() < Duration::from_secs(24 * 3600)).then(|| place.clone())
    })
}

fn store_place_memory(lat: f64, lon: f64, lang: &str, place: &ResolvedPlace) {
    let key = place_cache_key(lat, lon, lang);
    let cache = PLACE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap();
    if guard.len() >= 128 {
        guard.clear();
    }
    guard.insert(key, (Instant::now(), place.clone()));
}

/// Cached place lookup without any network request (memory, then disk).
pub fn load_cached_place(
    cache: &crate::cache::Cache,
    lat: f64,
    lon: f64,
    lang: &str,
) -> Option<ResolvedPlace> {
    if let Some(place) = cached_place_memory(lat, lon, lang) {
        return Some(place);
    }
    let (place, _) = cache
        .load::<ResolvedPlace>(&format!("place_{lang}"), lat, lon, crate::cache::MAX_AGE_SECS)?;
    store_place_memory(lat, lon, lang, &place);
    Some(place)
}

/// Reverse geocode with memory + disk cache (24 h, ~1 km rounding).
pub fn reverse_geocode_cached(
    cache: &crate::cache::Cache,
    lat: f64,
    lon: f64,
    lang: &str,
) -> ApiResult<ResolvedPlace> {
    if let Some(place) = load_cached_place(cache, lat, lon, lang) {
        return Ok(place);
    }
    wait_nominatim_throttle();
    let place = reverse_geocode(lat, lon, lang)?;
    store_place_memory(lat, lon, lang, &place);
    cache.save(&format!("place_{lang}"), lat, lon, &place);
    Ok(place)
}

/// A place remembered in the location popover, independent of the active city.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedLocation {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Optional per-category minimum severity overrides (`"wind" -> "severe"`,
    /// `"frost" -> "off"`). Absent categories fall back to the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_filter: Option<BTreeMap<String, String>>,
}

pub const MAX_SAVED: usize = 10;

/// Malformed stored JSON falls back to an empty list rather than failing.
pub fn parse_saved(json: &str) -> Vec<SavedLocation> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn serialize_saved(list: &[SavedLocation]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

/// Newest first, duplicate coordinates move to the top instead of repeating.
/// Preserves an existing `alert_filter` when the caller passes `None`.
pub fn add_saved(list: &mut Vec<SavedLocation>, mut place: SavedLocation) {
    if place.alert_filter.is_none() {
        if let Some(existing) = list.iter().find(|saved| same_place(saved, &place)) {
            place.alert_filter = existing.alert_filter.clone();
        }
    }
    list.retain(|saved| !same_place(saved, &place));
    list.insert(0, place);
    list.truncate(MAX_SAVED);
}

/// Update one category override for a saved place; `None` restores the global default.
pub fn set_saved_alert_filter(
    list: &mut [SavedLocation],
    lat: f64,
    lon: f64,
    category_key: &str,
    min_severity: Option<&str>,
) -> bool {
    let Some(place) = list
        .iter_mut()
        .find(|saved| is_same_coords(saved.lat, saved.lon, lat, lon))
    else {
        return false;
    };
    let normalized = min_severity
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(value) = normalized.as_deref() {
        if value != "off" && crate::alerts::severity_rank(Some(value)) < 0 {
            return false;
        }
    }
    if normalized.is_some()
        && !crate::alerts::AlertCategory::ALL
            .iter()
            .any(|c| c.as_key() == category_key)
    {
        return false;
    }
    let map = place.alert_filter.get_or_insert_with(BTreeMap::new);
    match normalized {
        Some(value) => { map.insert(category_key.to_string(), value); }
        None => { map.remove(category_key); }
    }
    if map.is_empty() {
        place.alert_filter = None;
    }
    true
}

pub fn remove_saved(list: &mut Vec<SavedLocation>, target: &SavedLocation) {
    list.retain(|saved| !same_place(saved, target));
}

/// Treat places within ~1 km as the same saved location.
pub fn is_same_coords(a_lat: f64, a_lon: f64, b_lat: f64, b_lon: f64) -> bool {
    (a_lat - b_lat).abs() < 0.01 && (a_lon - b_lon).abs() < 0.01
}

fn same_place(a: &SavedLocation, b: &SavedLocation) -> bool {
    is_same_coords(a.lat, a.lon, b.lat, b.lon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, lat: f64, lon: f64) -> SavedLocation {
        SavedLocation {
            name: name.to_string(),
            lat,
            lon,
            alert_filter: None,
        }
    }

    #[test]
    fn search_throttle_waits_one_second() {
        let now = Instant::now();
        assert!(throttle_wait(None, now).is_zero());
        assert_eq!(throttle_wait(Some(now), now), std::time::Duration::from_secs(1));
        assert!(throttle_wait(Some(now - std::time::Duration::from_secs(2)), now).is_zero());
    }

    #[test]
    fn saved_locations_round_trip_and_deduplicate() {
        assert!(parse_saved("not json").is_empty());
        assert!(parse_saved("").is_empty());

        let mut list = Vec::new();
        add_saved(&mut list, place("Berlin", 52.52, 13.405));
        add_saved(&mut list, place("Hamburg", 53.55, 9.99));
        add_saved(&mut list, place("Berlin", 52.520001, 13.405001));

        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Berlin");
        assert_eq!(parse_saved(&serialize_saved(&list)), list);

        remove_saved(&mut list, &place("Berlin", 52.52, 13.405));
        assert_eq!(list, vec![place("Hamburg", 53.55, 9.99)]);
    }

    #[test]
    fn saved_locations_are_capped() {
        let mut list = Vec::new();
        for index in 0..(MAX_SAVED + 4) {
            add_saved(&mut list, place(&format!("Place {index}"), index as f64, 0.0));
        }
        assert_eq!(list.len(), MAX_SAVED);
        assert_eq!(list[0].name, format!("Place {}", MAX_SAVED + 3));
    }

    #[test]
    fn saved_alert_filters_round_trip_and_survive_readd() {
        let legacy = r#"[{"name":"Berlin","lat":52.52,"lon":13.405}]"#;
        let mut list = parse_saved(legacy);
        assert_eq!(list[0].alert_filter, None);
        assert!(set_saved_alert_filter(&mut list, 52.52, 13.405, "frost", Some("off")));
        assert!(set_saved_alert_filter(&mut list, 52.52, 13.405, "wind", Some("severe")));
        let round = parse_saved(&serialize_saved(&list));
        assert_eq!(
            round[0].alert_filter.as_ref().and_then(|m| m.get("frost")).map(String::as_str),
            Some("off")
        );
        // Re-adding the same coordinates without a filter keeps the configured overrides.
        let mut updated = round;
        add_saved(&mut updated, place("Berlin", 52.52, 13.405));
        assert_eq!(
            updated[0].alert_filter.as_ref().and_then(|m| m.get("wind")).map(String::as_str),
            Some("severe")
        );
        // Clearing every entry removes the map cleanly, including whitespace-only values.
        assert!(set_saved_alert_filter(&mut updated, 52.52, 13.405, "frost", Some("   ")));
        assert!(updated[0].alert_filter.as_ref().is_some_and(|m| !m.contains_key("frost")));
        // Mixed-case valid overrides normalize to lowercase; unknown strings are rejected.
        assert!(set_saved_alert_filter(&mut updated, 52.52, 13.405, "wind", Some(" SEVERE ")));
        assert_eq!(
            updated[0].alert_filter.as_ref().and_then(|m| m.get("wind")).map(String::as_str),
            Some("severe")
        );
        assert!(!set_saved_alert_filter(&mut updated, 52.52, 13.405, "wind", Some("high")));
        assert_eq!(
            updated[0].alert_filter.as_ref().and_then(|m| m.get("wind")).map(String::as_str),
            Some("severe")
        );
        // Unknown category keys are rejected on write, while None can still clear stale keys.
        assert!(!set_saved_alert_filter(&mut updated, 52.52, 13.405, "snow-ice", Some("off")));
        assert!(updated[0].alert_filter.as_ref().is_some_and(|m| !m.contains_key("snow-ice")));
        assert!(set_saved_alert_filter(&mut updated, 52.52, 13.405, "snow-ice", None));
        set_saved_alert_filter(&mut updated, 52.52, 13.405, "wind", None);
        assert_eq!(updated[0].alert_filter, None);
    }

    #[test]
    fn nominatim_place_keeps_country_for_every_country() {
        let german = NomAddress {
            state: Some("Nordrhein-Westfalen".into()),
            country: Some("Deutschland".into()),
            country_code: Some("de".into()),
            ..NomAddress::default()
        };
        assert_eq!(
            format_nominatim_place(Some("Bielefeld"), "Bielefeld, Nordrhein-Westfalen, Deutschland", Some(&german)),
            "Bielefeld, Nordrhein-Westfalen, Deutschland"
        );
        let city_state = NomAddress {
            state: Some("Berlin".into()),
            country: Some("Deutschland".into()),
            country_code: Some("de".into()),
            ..NomAddress::default()
        };
        assert_eq!(
            format_nominatim_place(Some("Berlin"), "Berlin, Deutschland", Some(&city_state)),
            "Berlin, Deutschland"
        );
        let austria = NomAddress {
            state: Some("Wien".into()),
            country: Some("Österreich".into()),
            country_code: Some("at".into()),
            ..NomAddress::default()
        };
        assert_eq!(
            format_nominatim_place(Some("Wien"), "Wien, Österreich", Some(&austria)),
            "Wien, Österreich"
        );
        let us = NomAddress {
            city: Some("Austin".into()),
            state: Some("Texas".into()),
            country: Some("United States".into()),
            country_code: Some("us".into()),
            ..NomAddress::default()
        };
        assert_eq!(
            format_nominatim_place(Some("Austin"), "Austin, Travis County, Texas, United States", Some(&us)),
            "Austin, Texas, United States"
        );
        // A district/suburb in the address never replaces the main city.
        let district = NomAddress {
            city: Some("Bielefeld".into()),
            state: Some("Nordrhein-Westfalen".into()),
            country: Some("Deutschland".into()),
            country_code: Some("de".into()),
            ..NomAddress::default()
        };
        assert_eq!(
            format_nominatim_place(Some("Altenhagen"), "Altenhagen, Bielefeld, Deutschland", Some(&district)),
            "Bielefeld, Nordrhein-Westfalen, Deutschland"
        );
        // Missing name falls back to the first display-name segment.
        assert_eq!(
            format_nominatim_place(None, "Minden, Kreis Minden-Lübbecke, Deutschland", Some(&german)),
            "Minden, Nordrhein-Westfalen, Deutschland"
        );
    }

    #[test]
    fn format_place_hides_state_and_country_by_default() {
        assert_eq!(format_place("Berlin", None, None, false, false), "Berlin");
        assert_eq!(format_place("Berlin", Some("Berlin"), Some("Deutschland"), false, false), "Berlin");
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, None, false, false),
            "Bielefeld"
        );
        assert_eq!(
            format_place("Minden, Kreis Minden-Lübbecke, Nordrhein-Westfalen, Deutschland", None, None, false, false),
            "Minden"
        );
        assert_eq!(
            format_place("Austin, Travis County, Texas, United States", None, None, false, false),
            "Austin"
        );
        assert_eq!(
            format_place("Wien, Österreich", None, None, false, false),
            "Wien"
        );
        assert_eq!(
            format_place("Bielefeld-Nordost", Some("Nordrhein-Westfalen"), None, false, false),
            "Bielefeld-Nordost"
        );
        assert_eq!(format_place("", Some("Berlin"), None, true, true), "");
    }

    #[test]
    fn format_place_options_apply_to_every_country() {
        // Germany behaves like any other country now.
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, None, true, false),
            "Bielefeld, Nordrhein-Westfalen"
        );
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, None, false, true),
            "Bielefeld, Deutschland"
        );
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, None, true, true),
            "Bielefeld, Nordrhein-Westfalen, Deutschland"
        );
        // US state and country.
        assert_eq!(
            format_place("Austin, Texas, United States", None, None, true, false),
            "Austin, Texas"
        );
        assert_eq!(
            format_place("Austin, Texas, United States", None, None, false, true),
            "Austin, United States"
        );
        assert_eq!(
            format_place("Austin, Texas, United States", None, None, true, true),
            "Austin, Texas, United States"
        );
        // Legacy stored German name without country.
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen", None, Some("Deutschland"), true, true),
            "Bielefeld, Nordrhein-Westfalen, Deutschland"
        );
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen", None, None, true, false),
            "Bielefeld, Nordrhein-Westfalen"
        );
        // Two-part foreign name: second part is the country.
        assert_eq!(
            format_place("Wien, Österreich", None, None, true, false),
            "Wien"
        );
        assert_eq!(
            format_place("Wien, Österreich", None, None, false, true),
            "Wien, Österreich"
        );
        // A city-state must not repeat its name.
        assert_eq!(format_place("Berlin", Some("Berlin"), Some("Deutschland"), true, true), "Berlin, Deutschland");
        // Postal codes and districts are dropped for all countries.
        assert_eq!(
            format_place("Neustadt in Holstein, Kreis Ostholstein, Schleswig-Holstein, 23730, Deutschland", None, None, true, true),
            "Neustadt in Holstein, Schleswig-Holstein, Deutschland"
        );
    }

    #[test]
    fn reverse_geocode_prefers_main_city_over_suburb() {
        let bielefeld = r#"{
            "name": "Altenhagen",
            "display_name": "Altenhagen, Bielefeld, Nordrhein-Westfalen, Deutschland",
            "address": {
                "suburb": "Altenhagen",
                "city": "Bielefeld",
                "state": "Nordrhein-Westfalen",
                "country": "Deutschland",
                "country_code": "de"
            }
        }"#;
        let resolved = parse_reverse_geocode(bielefeld).unwrap();
        assert_eq!(resolved.city, "Bielefeld");
        assert_eq!(resolved.state.as_deref(), Some("Nordrhein-Westfalen"));
        assert_eq!(resolved.country.as_deref(), Some("Deutschland"));

        let berlin = r#"{
            "name": "Mitte",
            "display_name": "Mitte, Berlin, Deutschland",
            "address": {
                "suburb": "Mitte",
                "city": "Berlin",
                "state": "Berlin",
                "country": "Deutschland",
                "country_code": "de"
            }
        }"#;
        let resolved = parse_reverse_geocode(berlin).unwrap();
        assert_eq!(resolved.city, "Berlin");
        assert_eq!(resolved.state, None, "city-state must not repeat itself");
        assert_eq!(resolved.country.as_deref(), Some("Deutschland"));

        let village = r#"{
            "display_name": "Lage, Kreis Lippe, Deutschland",
            "address": {
                "village": "Lage",
                "county": "Kreis Lippe",
                "state": "Nordrhein-Westfalen",
                "country": "Deutschland"
            }
        }"#;
        assert_eq!(parse_reverse_geocode(village).unwrap().city, "Lage");

        let us = r#"{
            "display_name": "Austin, Travis County, Texas, United States",
            "address": {
                "city": "Austin",
                "county": "Travis County",
                "state": "Texas",
                "country": "United States",
                "country_code": "us"
            }
        }"#;
        let resolved = parse_reverse_geocode(us).unwrap();
        assert_eq!(resolved.city, "Austin");
        assert_eq!(resolved.state.as_deref(), Some("Texas"));
        assert_eq!(resolved.country.as_deref(), Some("United States"));
    }

    #[test]
    fn clean_area_name_strips_districts_and_prefixes() {
        assert_eq!(clean_area_name("Bielefeld-Nordost"), "Bielefeld");
        assert_eq!(clean_area_name("Bielefeld Nord-Ost"), "Bielefeld");
        assert_eq!(clean_area_name("Bielefeld - Mitte"), "Bielefeld");
        assert_eq!(clean_area_name("Berl. - Mitte"), "Berl.");
        assert_eq!(clean_area_name("Stadt Bielefeld"), "Bielefeld");
        assert_eq!(clean_area_name("Berlin"), "Berlin");
        assert_eq!(clean_area_name(""), "");
    }
}
