//! Location: automatic via the XDG location portal, manual via Nominatim search.

use crate::api::ApiResult;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Instant;
use std::time::Duration;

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

#[derive(Deserialize, Default)]
struct NomAddress {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    country_code: Option<String>,
}

/// City, plus state and (outside Germany) country when Nominatim knows them,
/// so equal names stay distinguishable without ever spelling out "Deutschland".
fn format_nominatim_place(
    name: Option<&str>,
    display_name: &str,
    address: Option<&NomAddress>,
) -> String {
    let city = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| display_name.split(',').next().map(str::trim))
        .unwrap_or_default()
        .to_string();
    if city.is_empty() {
        return String::new();
    }
    let same = |part: &str| part.eq_ignore_ascii_case(&city);
    let state = address
        .and_then(|a| a.state.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !same(s));
    let foreign_de = address
        .and_then(|a| a.country_code.as_deref())
        .is_some_and(|c| c.eq_ignore_ascii_case("de"));
    let country = address
        .and_then(|a| a.country.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !same(s))
        .filter(|s| !foreign_de && !s.eq_ignore_ascii_case("Deutschland") && !s.eq_ignore_ascii_case("Germany"))
        .filter(|s| state.is_none_or(|st| !st.eq_ignore_ascii_case(s)));
    let mut parts = vec![city];
    if let Some(state) = state {
        parts.push(state.to_string());
    }
    if let Some(country) = country {
        parts.push(country.to_string());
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

/// Display name for a stored place. Drops "Deutschland", postal codes and the
/// district; the state is shown only when `show_state` is on. Foreign places
/// keep their country, so "Wien, Österreich" never becomes just "Wien".
pub fn format_place(raw: &str, state_hint: Option<&str>, show_state: bool) -> String {
    let mut parts: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let was_germany = parts
        .last()
        .is_some_and(|s| s.eq_ignore_ascii_case("Deutschland") || s.eq_ignore_ascii_case("Germany"));
    if was_germany {
        parts.pop();
    }
    parts.retain(|s| !(s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit())));
    let Some(&city) = parts.first() else { return String::new() };
    let hint = state_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(city));
    if parts.len() == 1 {
        return match hint {
            Some(state) if show_state => format!("{city}, {state}"),
            _ => city.to_string(),
        };
    }
    let last = parts.last().copied().unwrap_or_default();
    let german = was_germany || is_german_state(last);
    if german {
        if show_state && !last.eq_ignore_ascii_case(city) {
            format!("{city}, {last}")
        } else {
            city.to_string()
        }
    } else if show_state {
        parts.join(", ")
    } else {
        format!("{city}, {last}")
    }
}

/// Blocking city search (run on a worker thread). Only called on Enter, never
/// per keystroke, to respect Nominatim's usage policy.
pub fn search_city(query: &str, lang: &str) -> ApiResult<Vec<Place>> {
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


static LAST_SEARCH: Mutex<Option<Instant>> = Mutex::new(None);

fn throttle_wait(last: Option<Instant>, now: Instant) -> std::time::Duration {
    last.map(|t| t + std::time::Duration::from_secs(1)).map(|ready| ready.saturating_duration_since(now)).unwrap_or_default()
}

/// `search_city` with Nominatim's 1-second minimum between requests.
pub fn search_city_rate_limited(query: &str, lang: &str) -> ApiResult<Vec<Place>> {
    {
        let mut guard = LAST_SEARCH.lock().unwrap();
        let wait = throttle_wait(*guard, Instant::now());
        if !wait.is_zero() { std::thread::sleep(wait); }
        *guard = Some(Instant::now());
    }
    search_city(query, lang)
}

/// A place remembered in the location popover, independent of the active city.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedLocation {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

pub const MAX_SAVED: usize = 10;

pub fn parse_saved(json: &str) -> Vec<SavedLocation> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn serialize_saved(list: &[SavedLocation]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

/// Newest first, duplicate coordinates move to the top instead of repeating.
pub fn add_saved(list: &mut Vec<SavedLocation>, place: SavedLocation) {
    list.retain(|saved| !same_place(saved, &place));
    list.insert(0, place);
    list.truncate(MAX_SAVED);
}

pub fn remove_saved(list: &mut Vec<SavedLocation>, target: &SavedLocation) {
    list.retain(|saved| !same_place(saved, target));
}

fn same_place(a: &SavedLocation, b: &SavedLocation) -> bool {
    (a.lat - b.lat).abs() < 0.01 && (a.lon - b.lon).abs() < 0.01
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, lat: f64, lon: f64) -> SavedLocation {
        SavedLocation {
            name: name.to_string(),
            lat,
            lon,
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
    fn nominatim_place_drops_germany_but_keeps_foreign_country() {
        let german = NomAddress {
            state: Some("Nordrhein-Westfalen".into()),
            country: Some("Deutschland".into()),
            country_code: Some("de".into()),
        };
        assert_eq!(
            format_nominatim_place(Some("Bielefeld"), "Bielefeld, Nordrhein-Westfalen, Deutschland", Some(&german)),
            "Bielefeld, Nordrhein-Westfalen"
        );
        let city_state = NomAddress {
            state: Some("Berlin".into()),
            country: Some("Deutschland".into()),
            country_code: Some("de".into()),
        };
        assert_eq!(
            format_nominatim_place(Some("Berlin"), "Berlin, Deutschland", Some(&city_state)),
            "Berlin"
        );
        let austria = NomAddress {
            state: Some("Wien".into()),
            country: Some("Österreich".into()),
            country_code: Some("at".into()),
        };
        assert_eq!(
            format_nominatim_place(Some("Wien"), "Wien, Österreich", Some(&austria)),
            "Wien, Österreich"
        );
        // Missing name falls back to the first display-name segment.
        assert_eq!(
            format_nominatim_place(None, "Minden, Kreis Minden-Lübbecke, Deutschland", Some(&german)),
            "Minden, Nordrhein-Westfalen"
        );
    }

    #[test]
    fn format_place_hides_state_by_default() {
        assert_eq!(format_place("Berlin", None, false), "Berlin");
        assert_eq!(format_place("Berlin", Some("Berlin"), false), "Berlin");
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, false),
            "Bielefeld"
        );
        assert_eq!(
            format_place("Minden, Kreis Minden-Lübbecke, Nordrhein-Westfalen, Deutschland", None, false),
            "Minden"
        );
        assert_eq!(
            format_place("Bielefeld-Nordost", Some("Nordrhein-Westfalen"), false),
            "Bielefeld-Nordost"
        );
        assert_eq!(format_place("", Some("Berlin"), true), "");
        assert_eq!(format_place("Berlin", None, true), "Berlin");
    }

    #[test]
    fn format_place_appends_the_state_when_asked() {
        assert_eq!(
            format_place("Bielefeld, Nordrhein-Westfalen, Deutschland", None, true),
            "Bielefeld, Nordrhein-Westfalen"
        );
        assert_eq!(
            format_place("Minden, Kreis Minden-Lübbecke, Nordrhein-Westfalen, Deutschland", None, true),
            "Minden, Nordrhein-Westfalen"
        );
        assert_eq!(
            format_place("Bielefeld-Nordost", Some("Nordrhein-Westfalen"), true),
            "Bielefeld-Nordost, Nordrhein-Westfalen"
        );
        // A city-state must not repeat its name.
        assert_eq!(format_place("Berlin", Some("Berlin"), true), "Berlin");
        // Foreign places keep state and country.
        assert_eq!(
            format_place("Wien, Österreich", None, true),
            "Wien, Österreich"
        );
        assert_eq!(
            format_place("Wien, Österreich", None, false),
            "Wien, Österreich"
        );
        // Postal codes and districts are dropped.
        assert_eq!(
            format_place("Neustadt in Holstein, Kreis Ostholstein, Schleswig-Holstein, 23730, Deutschland", None, true),
            "Neustadt in Holstein, Schleswig-Holstein"
        );
    }
}
