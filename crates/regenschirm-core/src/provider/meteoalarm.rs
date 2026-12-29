//! MeteoAlarm (EUMETNET) legacy Atom/CAP feeds: keyless, CC BY 4.0.
//!
//! One current-only feed per country. Entries are per warning area and carry
//! the `cap:` fields inline; polygons are included only by members that
//! publish them, so warnings stay list-only where the feed has none. The
//! feed never carries cancellation entries: a warning simply leaves the
//! current feed, which is the all-clear. The detailed CAP documents linked
//! per entry are not fetched (one request per warning would be too many for
//! the large feeds); the Atom entry already has everything shown here.
//!
//! The OGC EDR API is not used: its access control requires an API key.
//!
//! Caching and filtering:
//! - HTTP responses go through `provider::http_cache` (revalidating GET
//!   honouring `Expires`/`Last-Modified`); the raw country feed is persisted
//!   in the offline `Cache` as `meteoalarm_feed_<ISO>` with its fetch or
//!   revalidation timestamp via `save_feed_if_newer`;
//! - alerts and map areas are always filtered at the requested point:
//!   inline CAP polygons win, otherwise `EMMA_ID` codes are resolved with
//!   the offline `emma` outlines. Cached feeds are re-filtered on read, so
//!   small GPS moves keep warnings without refetching;
//! - feed entries are grouped by `(CAP identifier, title)` per area and then
//!   merged by CAP identifier for the list row (see `groups_from_feed` and
//!   `merged_groups`).

use crate::api::{Alert, AlertSource, AlertsResponse, ApiResult, parse_ts};
use crate::cache::Cache;
use crate::provider::emma;
use crate::warning_map::{WarningArea, WarningMap, WarningPoly};
use chrono::{DateTime, FixedOffset, Utc};
use std::collections::BTreeMap;
use std::time::SystemTime;

const FEED_BASE: &str = "https://feeds.meteoalarm.org/feeds/meteoalarm-legacy-atom-";
const BODY_LIMIT: u64 = 16 * 1024 * 1024;
const FEED_CACHE_PREFIX: &str = "meteoalarm_feed_";

/// ISO 3166-1 alpha-2 -> MeteoAlarm feed slug (feeds.meteoalarm.org list).
/// Also drives `capabilities_for` warning availability and
/// `time::place_offset`; non-member countries (e.g. GL, US) return `None`.
pub(crate) fn feed_slug(iso: &str) -> Option<&'static str> {
    Some(match iso {
        "AD" => "andorra",
        "AT" => "austria",
        "BA" => "bosnia-herzegovina",
        "BE" => "belgium",
        "BG" => "bulgaria",
        "HR" => "croatia",
        "CY" => "cyprus",
        "CZ" => "czechia",
        "DK" => "denmark",
        "EE" => "estonia",
        "FI" => "finland",
        "FR" => "france",
        "DE" => "germany",
        "GR" => "greece",
        "HU" => "hungary",
        "IS" => "iceland",
        "IE" => "ireland",
        "IL" => "israel",
        "IT" => "italy",
        "LV" => "latvia",
        "LT" => "lithuania",
        "LU" => "luxembourg",
        "MT" => "malta",
        "MD" => "moldova",
        "ME" => "montenegro",
        "NL" => "netherlands",
        "NO" => "norway",
        "PL" => "poland",
        "PT" => "portugal",
        "MK" => "republic-of-north-macedonia",
        "RO" => "romania",
        "RS" => "serbia",
        "SK" => "slovakia",
        "SI" => "slovenia",
        "ES" => "spain",
        "SE" => "sweden",
        "CH" => "switzerland",
        "UA" => "ukraine",
        "GB" => "united-kingdom",
        _ => return None,
    })
}

/// Resolve `(iso, feed slug)` for a point via the offline country rings;
/// `None` outside MeteoAlarm feed coverage.
fn feed_for(lat: f64, lon: f64) -> Option<(&'static str, &'static str)> {
    let iso = crate::provider::geo::country_code(lat, lon)?;
    feed_slug(iso).map(|slug| (iso, slug))
}

/// Fetch through the revalidating HTTP cache; `fetched_at` is the last network
/// fetch or 304 revalidation time for the offline feed cache.
fn fetch_origin(slug: &str) -> ApiResult<crate::provider::http_cache::FetchedBody> {
    crate::provider::http_cache::revalidating_get_with_origin(&format!("{FEED_BASE}{slug}"), BODY_LIMIT)
}

fn fetch(slug: &str) -> ApiResult<String> {
    fetch_origin(slug).map(|fetched| fetched.body)
}

/// Local wall clock for the feed's UTC stamps. EU DST rules apply to every
/// member except Iceland and Israel (each follows its own rule).
pub(crate) fn country_offset(iso: &str, lon: f64, utc: DateTime<Utc>) -> FixedOffset {
    let (base, dst) = match iso {
        // The Azores (west of -25°) keep UTC-1/UTC+0 while the mainland and
        // Madeira run UTC+0/+1.
        "PT" if lon < -25.0 => (-60, true),
        // The Canary Islands (west of -10°) run UTC+0/+1; mainland Spain and
        // the Balearics use UTC+1/+2.
        "ES" if lon < -10.0 => (0, true),
        "GB" | "IE" | "PT" => (0, true),
        "IS" => (0, false),
        "FI" | "EE" | "LV" | "LT" | "RO" | "BG" | "GR" | "CY" | "UA" | "MD" => (120, true),
        "IL" => (120, true),
        _ => (60, true),
    };
    let is_dst = if iso == "IL" {
        crate::provider::is_israel_dst(utc)
    } else {
        dst && crate::provider::is_eu_dst(utc)
    };
    let add = if is_dst { 60 } else { 0 };
    FixedOffset::east_opt((base + add) * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
}

/// Convert a CAP UTC timestamp to the country's local wall clock; invalid
/// timestamps are dropped.
fn local_stamp(ts: &str, iso: &str, lon: f64) -> Option<String> {
    let parsed = parse_ts(ts)?;
    let utc = parsed.with_timezone(&Utc);
    Some(utc.with_timezone(&country_offset(iso, lon, utc)).to_rfc3339())
}

/// Map CAP severity names to canonical ranks; anything unknown is `minor`.
pub(crate) fn severity_from_cap(cap: &str) -> &'static str {
    match cap.trim().to_ascii_lowercase().as_str() {
        "extreme" => "extreme",
        "severe" => "severe",
        "moderate" => "moderate",
        _ => "minor",
    }
}

/// Earliest of two onset stamps when both parse; keeps the existing value on
/// malformed input or when one side is missing.
fn earlier(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ts(&a), parse_ts(&b)) {
            (Some(ta), Some(tb)) if tb < ta => Some(b),
            _ => Some(a),
        },
        (a, b) => a.or(b),
    }
}

/// Latest of two expiry stamps when both parse; keeps the existing value on
/// malformed input or when one side is missing.
fn later(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ts(&a), parse_ts(&b)) {
            (Some(ta), Some(tb)) if tb > ta => Some(b),
            _ => Some(a),
        },
        (a, b) => a.or(b),
    }
}

fn entries(xml: &str) -> Vec<&str> {
    crate::provider::xml::blocks(xml, "<entry>", "</entry>")
}

/// Parse a CAP `lat,lon ...` polygon into a `WarningPoly`; fewer than three
/// points is rejected. Bbox order matches `WarningPoly`: `(min_lat, max_lat,
/// min_lon, max_lon)`.
pub(crate) fn parse_polygon(raw: &str) -> Option<WarningPoly> {
    let ring = crate::provider::xml::polygon_ring(raw);
    if ring.len() < 3 {
        return None;
    }
    let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(lat, lon) in &ring {
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
    }
    Some(WarningPoly { bbox: (min_lat, max_lat, min_lon, max_lon), rings: vec![ring] })
}

/// One raw Atom entry before area grouping; `is_actual` drops non-Actual
/// messages (e.g. test or exercise) and `is_cancel` marks CAP `Cancel`
/// messages.
struct Entry {
    identifier: String,
    event: String,
    title: String,
    severity: &'static str,
    onset: Option<String>,
    expires: Option<String>,
    area: Option<String>,
    polygons: Vec<WarningPoly>,
    emma_ids: Vec<String>,
    url: Option<String>,
    is_cancel: bool,
    is_actual: bool,
}

/// Only single-warning CAP links on the MeteoAlarm host are accepted:
/// `https://feeds.meteoalarm.org/api/v1/warnings/feeds-<slug>/<id>`.
/// Country feed URLs, other hosts and arbitrary paths are rejected so a
/// remote feed cannot inject phishing links or unexpected requests.
fn warning_cap_url(url: &str) -> bool {
    const BASE: &str = "https://feeds.meteoalarm.org";
    if !crate::provider::trusted_provider_url(BASE, url) {
        return false;
    }
    let path = url[BASE.len()..].split(['?', '#']).next().unwrap_or("");
    let mut parts = path.trim_start_matches('/').split('/');
    let (Some("api"), Some("v1"), Some("warnings"), Some(feed), Some(id), None) = (
        parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next(),
    ) else {
        return false;
    };
    feed.starts_with("feeds-") && feed.len() > "feeds-".len() && !id.is_empty()
}

/// First `application/cap+xml` link in an entry whose href passes
/// `warning_cap_url`, with XML entities unescaped.
fn entry_url(entry: &str) -> Option<String> {
    let mut rest = entry;
    while let Some(index) = rest.find("application/cap+xml") {
        let tag_start = rest[..index].rfind("<link").unwrap_or(0);
        let tag = &rest[tag_start..];
        let end = tag.find('>')?;
        let tag = &tag[..end];
        if let Some(href) = tag.find("href=\"") {
            let after = &tag[href + "href=\"".len()..];
            if let Some(quote) = after.find('"') {
                let url = crate::provider::xml::unescape(&after[..quote]);
                if warning_cap_url(&url) {
                    return Some(url);
                }
            }
        }
        rest = &rest[index + "application/cap+xml".len()..];
    }
    None
}

fn push_unique(out: &mut Vec<String>, code: &str) {
    let code = code.trim();
    if !code.is_empty() && !out.iter().any(|existing| existing == code) {
        out.push(code.to_string());
    }
}

/// EMMA_ID codes of an entry: from `cap:geocode` blocks and from the
/// `meteoalarm.org?geocode=EMMA_ID:FR035` link (feeds that publish NUTS,
/// FIPS or other codes still name the EMMA_ID there). Order is preserved
/// and duplicates are removed.
fn entry_emma_ids(entry: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = entry;
    while let Some(index) = rest.find("<cap:geocode>") {
        let block = &rest[index..];
        let Some(end) = block.find("</cap:geocode>") else { break };
        let content = &block[..end];
        let is_emma = crate::provider::xml::text(content, "valueName")
            .is_some_and(|name| name.trim().eq_ignore_ascii_case("EMMA_ID"));
        if is_emma {
            if let Some(code) = crate::provider::xml::text(content, "value") {
                push_unique(&mut out, &code);
            }
        }
        rest = &block[end + "</cap:geocode>".len()..];
    }
    let mut rest = entry;
    while let Some(index) = rest.find("geocode=EMMA_ID:") {
        let after = &rest[index + "geocode=EMMA_ID:".len()..];
        let code: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        push_unique(&mut out, &code);
        rest = after;
    }
    out
}

/// Parse all Atom entries; entries without an identifier are skipped, a
/// missing status counts as Actual, and missing severity defaults to minor.
fn entries_parsed(xml: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for entry in entries(xml) {
        let Some(identifier) =
            crate::provider::xml::text(entry, "identifier").filter(|s| !s.is_empty())
        else {
            continue;
        };
        let is_actual = crate::provider::xml::text(entry, "status")
            .is_none_or(|status| status.eq_ignore_ascii_case("Actual"));
        let severity =
            severity_from_cap(&crate::provider::xml::text(entry, "severity").unwrap_or_default());
        let polygons: Vec<WarningPoly> = crate::provider::xml::all(entry, "polygon")
            .iter()
            .filter_map(|raw| parse_polygon(raw))
            .collect();
        out.push(Entry {
            identifier,
            event: crate::provider::xml::text(entry, "event").unwrap_or_default(),
            title: crate::provider::xml::text(entry, "title").unwrap_or_default(),
            severity,
            onset: crate::provider::xml::text(entry, "onset"),
            expires: crate::provider::xml::text(entry, "expires"),
            area: crate::provider::xml::text(entry, "areaDesc").filter(|a| !a.is_empty()),
            polygons,
            emma_ids: entry_emma_ids(entry),
            url: entry_url(entry),
            is_cancel: crate::provider::xml::text(entry, "message_type")
                .is_some_and(|kind| kind.eq_ignore_ascii_case("Cancel")),
            is_actual,
        });
    }
    out
}

/// Area-level warning after grouping entries that share CAP identifier and
/// title, with combined intervals, areas, polygons and EMMA codes.
struct Group {
    identifier: String,
    event: String,
    title: String,
    severity: &'static str,
    onset: Option<String>,
    expires: Option<String>,
    areas: Vec<String>,
    inline_polygons: Vec<WarningPoly>,
    emma_ids: Vec<String>,
    url: Option<String>,
    is_cancel: bool,
}

/// Group feed entries by CAP identifier and title (one group per warning
/// area). Non-Actual entries are dropped; severity is the maximum, onset the
/// earliest and expiry the latest across the group, areas and EMMA codes are
/// deduplicated, and EMMA codes are restricted to the feed's country `iso`.
/// Inline polygons win over EMMA_ID outlines for the same group, so list and
/// map use the same authoritative geometry.
fn groups_from_feed(xml: &str, iso: &str) -> Vec<Group> {
    let mut map: BTreeMap<(String, String), Group> = BTreeMap::new();
    for entry in entries_parsed(xml) {
        if !entry.is_actual {
            continue;
        }
        let key = (entry.identifier.clone(), entry.title.clone());
        let group = map.entry(key).or_insert_with(|| Group {
            identifier: entry.identifier.clone(),
            event: entry.event.clone(),
            title: entry.title.clone(),
            severity: entry.severity,
            onset: None,
            expires: None,
            areas: Vec::new(),
            inline_polygons: Vec::new(),
            emma_ids: Vec::new(),
            url: None,
            is_cancel: false,
        });
        if group.url.is_none() {
            group.url = entry.url;
        }
        if crate::alerts::severity_rank(Some(entry.severity))
            > crate::alerts::severity_rank(Some(group.severity))
        {
            group.severity = entry.severity;
        }
        if group.event.is_empty() {
            group.event = entry.event;
        }
        group.onset = earlier(group.onset.take(), entry.onset);
        group.expires = later(group.expires.take(), entry.expires);
        let area = entry.area.or_else(|| entry.emma_ids.first().cloned());
        if let Some(area) = area {
            if !group.areas.contains(&area) {
                group.areas.push(area);
            }
        }
        if !entry.polygons.is_empty() {
            group.inline_polygons.extend(entry.polygons);
        }
        for id in entry.emma_ids {
            if id.starts_with(iso) && !group.emma_ids.contains(&id) {
                group.emma_ids.push(id);
            }
        }
        group.is_cancel |= entry.is_cancel;
    }
    map.into_values().collect()
}

/// Point match for one area group: inline CAP polygons are authoritative
/// when present, otherwise the point's EMMA codes must overlap the group's.
fn group_matches(group: &Group, codes: &[&str], lat: f64, lon: f64) -> bool {
    if !group.inline_polygons.is_empty() {
        return crate::warning_map::point_in_polys(lat, lon, &group.inline_polygons);
    }
    group.emma_ids.iter().any(|id| codes.iter().any(|code| code == id))
}

/// Simplified EMMA region outlines for map rendering; each outer ring
/// determines the bbox and all rings (outer plus holes) are copied into the
/// `WarningPoly`.
fn region_polys(region: &emma::Region) -> Vec<WarningPoly> {
    region
        .polys
        .iter()
        .filter_map(|rings| {
            let outer = rings.first()?;
            let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
            for &(lat, lon) in outer {
                min_lat = min_lat.min(lat);
                max_lat = max_lat.max(lat);
                min_lon = min_lon.min(lon);
                max_lon = max_lon.max(lon);
            }
            Some(WarningPoly {
                bbox: (min_lat, max_lat, min_lon, max_lon),
                rings: rings.clone(),
            })
        })
        .collect()
}

/// Map polygons for one area group: inline CAP polygons win; otherwise
/// resolve EMMA_ID codes to simplified outlines, restricted to country `iso`.
fn group_polygons(group: &Group, iso: &str) -> Vec<WarningPoly> {
    if !group.inline_polygons.is_empty() {
        return group.inline_polygons.clone();
    }
    group
        .emma_ids
        .iter()
        .filter_map(|id| emma::region(id))
        .filter(|region| region.country == iso.as_bytes())
        .flat_map(region_polys)
        .collect()
}

/// List-row warning merged from all area groups sharing a CAP identifier.
struct Merged {
    event: String,
    title: String,
    severity: &'static str,
    onset: Option<String>,
    expires: Option<String>,
    areas: Vec<String>,
    url: Option<String>,
    is_cancel: bool,
}

/// One warning per CAP identifier: several area groups with the same
/// identifier collapse into one list row with the combined area names.
fn merged_groups(groups: Vec<Group>) -> Vec<(String, Merged)> {
    let mut map: BTreeMap<String, Merged> = BTreeMap::new();
    for group in groups {
        let merged = map.entry(group.identifier).or_insert_with(|| Merged {
            event: group.event.clone(),
            title: group.title.clone(),
            severity: group.severity,
            onset: None,
            expires: None,
            areas: Vec::new(),
            url: None,
            is_cancel: false,
        });
        if merged.url.is_none() {
            merged.url = group.url;
        }
        if crate::alerts::severity_rank(Some(group.severity))
            > crate::alerts::severity_rank(Some(merged.severity))
        {
            merged.severity = group.severity;
        }
        if merged.event.is_empty() {
            merged.event = group.event;
        }
        if merged.title.is_empty() {
            merged.title = group.title;
        }
        merged.onset = earlier(merged.onset.take(), group.onset);
        merged.expires = later(merged.expires.take(), group.expires);
        for area in group.areas {
            if !merged.areas.contains(&area) {
                merged.areas.push(area);
            }
        }
        merged.is_cancel |= group.is_cancel;
    }
    map.into_iter().collect()
}

fn empty_alerts() -> AlertsResponse {
    AlertsResponse { alerts: Vec::new(), location: None, civil_failed: false, civil_fetched_at: None }
}

/// Alerts for one place. Feeds carry polygons only for some members; the rest
/// identify areas by EMMA_ID, resolved against the offline region outlines.
/// Filtering happens per warning area so multi-area warnings keep the title
/// of the region that actually applies.
fn alerts_from_feed(xml: &str, iso: &str, lat: f64, lon: f64) -> Vec<Alert> {
    let codes = emma::codes_for_point(iso, lat, lon);
    let matching: Vec<Group> = groups_from_feed(xml, iso)
        .into_iter()
        .filter(|group| group_matches(group, &codes, lat, lon))
        .collect();
    merged_groups(matching)
        .into_iter()
        .map(|(identifier, merged)| Alert {
            id: crate::provider::fnv1a_id(&identifier),
            severity: Some(merged.severity.to_string()),
            onset: merged
                .onset
                .as_deref()
                .and_then(|ts| local_stamp(ts, iso, lon))
                .unwrap_or_default(),
            expires: merged.expires.as_deref().and_then(|ts| local_stamp(ts, iso, lon)),
            event_de: None,
            event_en: (!merged.event.is_empty()).then_some(merged.event),
            headline_de: None,
            headline_en: (!merged.title.is_empty()).then_some(merged.title),
            description_de: None,
            description_en: None,
            instruction_de: None,
            instruction_en: None,
            // `AlertSource::Dwd` marks a non-civil warning (see `alerts::is_civil`);
            // the visible source label comes from `alert_source_label` below.
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some("MeteoAlarm".to_string()),
            external_id: Some(identifier),
            area_desc: (!merged.areas.is_empty()).then(|| merged.areas.join(", ")),
            sender_name: Some("MeteoAlarm".to_string()),
            url: merged.url,
            is_cancel: merged.is_cancel,
            scope: crate::api::WarningScope::Commune,
        })
        .collect()
}

/// True when the cached raw country feed contains any inline CAP polygon
/// groups; `None` when no cached feed is available. Inline polygons bypass
/// EMMA region filtering, so nearby points cannot be compared by EMMA codes.
pub(crate) fn cached_feed_has_inline_polygons(
    cache: &Cache,
    iso: &str,
    max_age_secs: i64,
) -> Option<bool> {
    let (body, _) = cache.load_named::<String>(&feed_cache_key(iso), max_age_secs)?;
    Some(
        groups_from_feed(&body, iso)
            .into_iter()
            .any(|group| !group.inline_polygons.is_empty()),
    )
}

/// Fetch the country feed and filter it to the point; places without feed
/// coverage return an empty alert list, not an error.
pub fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let Some((iso, slug)) = feed_for(lat, lon) else {
        return Ok(empty_alerts());
    };
    let body = fetch(slug)?;
    let alerts = alerts_from_feed(&body, iso, lat, lon);
    Ok(AlertsResponse { alerts, location: None, civil_failed: false, civil_fetched_at: None })
}

fn feed_cache_key(iso: &str) -> String {
    format!("{FEED_CACHE_PREFIX}{iso}")
}

/// Persist the raw country feed only when its fetch/revalidation timestamp is
/// newer than the last one written by this process. Fresh in-memory cache hits
/// keep the old `fetched_at`, so they do not cause redundant writes, and a
/// slower parallel caller cannot overwrite a newer body with an older one.
fn save_feed_if_newer(cache: &Cache, iso: &str, fetched_at: SystemTime, body: &str) {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    static WRITTEN: OnceLock<Mutex<HashMap<(PathBuf, String), SystemTime>>> = OnceLock::new();
    let written = WRITTEN.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (cache.base_dir().to_path_buf(), iso.to_string());
    let mut guard = written.lock().unwrap_or_else(|error| error.into_inner());
    if guard.get(&key).is_some_and(|last| *last >= fetched_at) {
        return;
    }
    cache.save_named_at(&feed_cache_key(iso), fetched_at, &body);
    guard.insert(key, fetched_at);
}

/// Fetch alerts and persist the raw country feed (if newer) before
/// filtering at the current point, so offline reads can re-filter later.
pub(crate) fn alerts_cached(cache: &Cache, lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let Some((iso, slug)) = feed_for(lat, lon) else {
        return Ok(empty_alerts());
    };
    let fetched = fetch_origin(slug)?;
    save_feed_if_newer(cache, iso, fetched.fetched_at, &fetched.body);
    let alerts = alerts_from_feed(&fetched.body, iso, lat, lon);
    Ok(AlertsResponse { alerts, location: None, civil_failed: false, civil_fetched_at: None })
}

/// Load the persisted raw country feed within `max_age_secs` and filter it
/// at the current point; returns the answer and the feed's save timestamp.
pub(crate) fn cached_alerts(
    cache: &Cache, lat: f64, lon: f64, max_age_secs: i64,
) -> Option<(AlertsResponse, SystemTime)> {
    let (iso, _) = feed_for(lat, lon)?;
    let (body, saved) = cache.load_named::<String>(&feed_cache_key(iso), max_age_secs)?;
    let alerts = alerts_from_feed(&body, iso, lat, lon);
    Some((AlertsResponse { alerts, location: None, civil_failed: false, civil_fetched_at: None }, saved))
}

/// Map polygons for the whole feed: inline polygons when present, otherwise
/// the EMMA_ID region outlines. Cancelled and expired groups are dropped;
/// each area group keeps its own popup headline. Areas using EMMA outlines
/// carry `hit_iso`/`hit_emma_ids` so `WarningMap::hit_test_at` resolves the
/// exact point region codes instead of using simplified outlines. Areas are
/// sorted by severity rank.
fn warning_map_from_feed(
    xml: &str, iso: &str, lon: f64, now: DateTime<Utc>,
) -> Vec<WarningArea> {
    let mut areas: Vec<WarningArea> = groups_from_feed(xml, iso)
        .into_iter()
        .filter(|group| {
            !group.is_cancel
                && !group
                    .expires
                    .as_deref()
                    .and_then(parse_ts)
                    .is_some_and(|exp| exp.with_timezone(&Utc) <= now)
        })
        .filter_map(|group| {
            let polygons = group_polygons(&group, iso);
            if polygons.is_empty() {
                return None;
            }
            let (hit_iso, hit_emma_ids) = if group.inline_polygons.is_empty() {
                (Some(iso.to_string()), group.emma_ids.clone())
            } else {
                (None, Vec::new())
            };
            let (r, g, b) = crate::alerts::severity_color(Some(group.severity));
            Some(WarningArea {
                event: if group.event.is_empty() {
                    group.title.clone()
                } else {
                    group.event
                },
                severity: group.severity.to_string(),
                color: (r, g, b),
                headline: group.title,
                description: String::new(),
                instruction: None,
                onset: group.onset.as_deref().and_then(|ts| local_stamp(ts, iso, lon)),
                expires: group.expires.as_deref().and_then(|ts| local_stamp(ts, iso, lon)),
                polygons,
                hit_iso,
                hit_emma_ids,
                scope: crate::api::WarningScope::Commune,
                identifier: None,
                area_desc: None,
                sender_name: None,
            })
        })
        .collect();
    areas.sort_by_key(|area| crate::alerts::severity_rank(Some(&area.severity)));
    areas
}

/// Warning map areas for the country feed covering the point; no feed
/// coverage yields an empty map.
pub fn warning_map(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    let Some((iso, slug)) = feed_for(lat, lon) else {
        return Ok(WarningMap::default());
    };
    let body = fetch(slug)?;
    Ok(WarningMap { areas: warning_map_from_feed(&body, iso, lon, now) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> DateTime<FixedOffset> {
        parse_ts(value).unwrap()
    }

    #[test]
    fn feed_slugs_cover_the_members() {
        assert_eq!(feed_slug("DK"), Some("denmark"));
        assert_eq!(feed_slug("GB"), Some("united-kingdom"));
        assert_eq!(feed_slug("MK"), Some("republic-of-north-macedonia"));
        assert_eq!(feed_slug("GL"), None);
        assert_eq!(feed_slug("US"), None);
    }

    #[test]
    fn offsets_follow_eu_dst_and_iceland() {
        let winter = at("2026-01-15T12:00:00Z").with_timezone(&Utc);
        let summer = at("2026-07-15T12:00:00Z").with_timezone(&Utc);
        assert_eq!(country_offset("FR", 2.35, winter).local_minus_utc(), 3600);
        assert_eq!(country_offset("FR", 2.35, summer).local_minus_utc(), 7200);
        assert_eq!(country_offset("GB", -0.13, winter).local_minus_utc(), 0);
        assert_eq!(country_offset("GB", -0.13, summer).local_minus_utc(), 3600);
        assert_eq!(country_offset("FI", 24.9, winter).local_minus_utc(), 7200);
        assert_eq!(country_offset("IS", -21.9, winter).local_minus_utc(), 0);
        assert_eq!(country_offset("IS", -21.9, summer).local_minus_utc(), 0);
        // Lisbon/Madeira vs the Azores (same latitude, different longitude).
        assert_eq!(country_offset("PT", -9.14, winter).local_minus_utc(), 0);
        assert_eq!(country_offset("PT", -27.22, winter).local_minus_utc(), -3600);
        assert_eq!(country_offset("PT", -27.22, summer).local_minus_utc(), 0);
        // Madrid vs Tenerife.
        assert_eq!(country_offset("ES", -3.70, winter).local_minus_utc(), 3600);
        assert_eq!(country_offset("ES", -16.63, winter).local_minus_utc(), 0);
        assert_eq!(country_offset("ES", -16.63, summer).local_minus_utc(), 3600);
        // Israel switches on the Friday before the last Sunday in March and
        // back on the Saturday before the last Sunday in October.
        let il_before = at("2026-03-26T23:59:59Z").with_timezone(&Utc);
        let il_spring = at("2026-03-27T00:00:00Z").with_timezone(&Utc);
        let il_end_before = at("2026-10-24T22:59:59Z").with_timezone(&Utc);
        let il_end = at("2026-10-24T23:00:00Z").with_timezone(&Utc);
        assert_eq!(country_offset("IL", 35.214, il_before).local_minus_utc(), 7200);
        assert_eq!(country_offset("IL", 35.214, il_spring).local_minus_utc(), 10800);
        assert_eq!(country_offset("IL", 35.214, il_end_before).local_minus_utc(), 10800);
        assert_eq!(country_offset("IL", 35.214, il_end).local_minus_utc(), 7200);
    }

    #[test]
    fn denmark_feed_uses_emma_regions() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_denmark.xml");
        let alerts = alerts_from_feed(xml, "DK", 55.6761, 12.5683);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].area_desc.as_deref().unwrap_or("").contains("København"));
        assert_eq!(alerts[0].severity.as_deref(), Some("moderate"));
        assert!(!alerts[0].onset.is_empty());
        assert!(alerts[0].expires.is_some());
        assert!(parse_ts(&local_stamp("2026-12-14T15:00:00+00:00", "DK", 12.57).unwrap()).is_some());
        let stamp = local_stamp("2026-12-14T15:00:00+00:00", "DK", 12.57).unwrap();
        assert!(stamp.ends_with("+01:00"), "{stamp}");
        let jutland = alerts_from_feed(xml, "DK", 56.0, 10.0);
        assert!(jutland
            .iter()
            .all(|a| !a.area_desc.as_deref().unwrap_or("").contains("København")));
    }

    #[test]
    fn france_entries_keep_region_titles() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_france.xml");
        assert_eq!(entries(xml).len(), 6);
        let groups = groups_from_feed(xml, "FR");
        assert_eq!(groups.len(), 6, "multi-area identifiers stay split by region title");
        assert!(groups.iter().any(|group| group.title.contains("Isère")));
    }

    #[test]
    fn netherlands_polygons_build_map_areas() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_netherlands.xml");
        let now = parse_ts("2026-12-14T18:00:00Z").unwrap().with_timezone(&Utc);
        let map = WarningMap { areas: warning_map_from_feed(xml, "NL", 4.90, now) };
        // Texel polygon from the feed.
        assert!(map.hit_test_at(52.90, 4.70, now).is_some(), "Hit inside the Waddenzee warning area");
        assert!(map.hit_test_at(49.00, 2.00, now).is_none(), "No warning for France");
    }

    #[test]
    fn alerts_are_filtered_to_the_place() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_netherlands.xml");
        // Same point as the map hit-test: inside the Texel warning polygon.
        let inside = alerts_from_feed(xml, "NL", 52.90, 4.70);
        assert!(!inside.is_empty());
        // Far away (France) no Dutch warning applies.
        assert!(alerts_from_feed(xml, "NL", 49.00, 2.00).is_empty());
        // EMMA_ID-only feeds filter to the place too (Denmark).
        let dk = include_str!("../../../../tests/fixtures/meteoalarm_denmark.xml");
        assert!(!alerts_from_feed(dk, "DK", 55.6761, 12.5683).is_empty());
    }

    #[test]
    fn italy_rome_gets_only_lazio_warnings() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_italy.xml");
        let alerts = alerts_from_feed(xml, "IT", 41.9028, 12.4964);
        assert!(!alerts.is_empty());
        assert!(
            alerts.iter().all(|a| a.area_desc.as_deref().unwrap_or("").contains("Lazio")),
            "Rome must only show Lazio warnings: {:?}",
            alerts.iter().map(|a| a.area_desc.clone()).collect::<Vec<_>>()
        );
        assert!(alerts.iter().all(|a| a.headline_en.as_deref().unwrap_or("").contains("Lazio")));
        assert!(alerts.iter().all(|a| a.url.as_deref().is_some_and(|u| u.contains("/api/v1/warnings/feeds-italy/"))));
        // Foreign links and country feeds are dropped rather than shown as
        // "Original warning"; only a single-warning CAP path is accepted.
        let hostile = r#"<entry><link type="application/cap+xml" href="https://evil.example/phish"/></entry>"#;
        assert_eq!(entry_url(hostile), None);
        let country_feed = r#"<entry><link type="application/cap+xml" href="https://feeds.meteoalarm.org/feeds/meteoalarm-legacy-atom-italy"/></entry>"#;
        assert_eq!(entry_url(country_feed), None);
        let valid = r#"<entry><link type="application/cap+xml" href="https://feeds.meteoalarm.org/api/v1/warnings/feeds-italy/abc-123"/></entry>"#;
        assert_eq!(entry_url(valid).as_deref(), Some("https://feeds.meteoalarm.org/api/v1/warnings/feeds-italy/abc-123"));
        // Milan gets Lombardia, never Lazio.
        let milan = alerts_from_feed(xml, "IT", 45.4642, 9.1900);
        assert!(!milan.is_empty());
        assert!(milan.iter().all(|a| a.area_desc.as_deref().unwrap_or("").contains("Lombardia")));
    }

    #[test]
    fn multi_area_warning_keeps_matching_region_title() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_france.xml");
        // Grenoble is in Isère (FR034), the third area of identifier 81875afc.
        let alerts = alerts_from_feed(xml, "FR", 45.1885, 5.7245);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].headline_en.as_deref().unwrap_or("").contains("Isère"));
        assert_eq!(alerts[0].area_desc.as_deref(), Some("Isère"));
    }

    #[test]
    fn netherlands_inline_polygon_is_not_duplicated_by_emma_region() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_netherlands.xml");
        let now = parse_ts("2026-12-14T18:00:00Z").unwrap().with_timezone(&Utc);
        let areas = warning_map_from_feed(xml, "NL", 4.70, now);
        let texel: Vec<_> = areas.iter().filter(|a| a.headline.contains("Texel")).collect();
        assert_eq!(texel.len(), 1);
        assert_eq!(texel[0].polygons.len(), 1, "inline polygon wins over EMMA outline");
        let alerts = alerts_from_feed(xml, "NL", 52.90, 4.70);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].area_desc.as_deref().unwrap_or("").contains("Texel"));
        assert!(alerts_from_feed(xml, "NL", 52.37, 4.90)
            .iter()
            .all(|a| !a.area_desc.as_deref().unwrap_or("").contains("Texel")));
        // 52.8625, 4.70 lies inside the coarser EMMA outline NL804 but outside
        // the feed's inline Texel polygon: the inline polygon is authoritative.
        assert!(alerts_from_feed(xml, "NL", 52.8625, 4.70).is_empty());
        let map = WarningMap { areas };
        assert!(map.hit_test_at(52.8625, 4.70, now).is_none());
    }

    #[test]
    fn emma_ids_drive_warning_map_and_expired_entries_are_dropped() {
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_italy.xml");
        let active = parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let areas = warning_map_from_feed(xml, "IT", 12.4964, active);
        assert!(!areas.is_empty());
        assert!(areas.iter().any(|area| area.headline.contains("Lazio")));
        assert!(
            areas.iter().all(|area| !area.headline.contains("Fog")),
            "expired 15/16 Dec fog entries must not reach the map"
        );
        assert!(areas.iter().all(|area| {
            area.expires.as_deref().and_then(parse_ts).is_none_or(|exp| exp.with_timezone(&Utc) > active)
        }));
        let map = WarningMap { areas };
        assert!(map.hit_test_at(41.9028, 12.4964, active).is_some(), "Rome is inside Lazio");
        let rome = map.hit_test_at(41.9028, 12.4964, active).unwrap();
        assert!(rome.headline.contains("Wind"), "active wind warning wins over future rain: {}", rome.headline);
        assert!(map.hit_test_at(45.4642, 9.19, active).is_some(), "Milan is inside Lombardia");
        assert!(map.hit_test_at(43.7696, 11.2558, active).is_some(), "Florence is inside Toscana mainland");
        assert!(map.hit_test_at(42.8136, 10.3278, active).is_some(), "Portoferraio is inside Toscana island");
        let later = parse_ts("2026-12-21T00:00:00Z").unwrap().with_timezone(&Utc);
        assert!(warning_map_from_feed(xml, "IT", 12.4964, later).is_empty());
    }

    #[test]
    fn map_hit_test_uses_exact_emma_geometry_at_the_coast() {
        let xml = r#"<feed>
            <entry>
                <cap:identifier>HR023-test</cap:identifier>
                <cap:event>Wind</cap:event>
                <cap:severity>Moderate</cap:severity>
                <cap:onset>2026-12-17T18:00:00+00:00</cap:onset>
                <cap:expires>2026-12-19T22:59:00+00:00</cap:expires>
                <cap:areaDesc>Zadarska</cap:areaDesc>
                <cap:geocode><valueName>EMMA_ID</valueName><value>HR023</value></cap:geocode>
                <title>Wind - Zadarska</title>
            </entry>
            <entry>
                <cap:identifier>HR804-test</cap:identifier>
                <cap:event>Wind</cap:event>
                <cap:severity>Severe</cap:severity>
                <cap:onset>2026-12-17T18:00:00+00:00</cap:onset>
                <cap:expires>2026-12-19T22:59:00+00:00</cap:expires>
                <cap:areaDesc>Sea zone</cap:areaDesc>
                <cap:geocode><valueName>EMMA_ID</valueName><value>HR804</value></cap:geocode>
                <title>Wind - Sea zone</title>
            </entry>
        </feed>"#;
        let now = parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let alerts = alerts_from_feed(xml, "HR", 43.937, 15.165);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].headline_en.as_deref().unwrap_or("").contains("Zadarska"));
        let map = WarningMap { areas: warning_map_from_feed(xml, "HR", 15.165, now) };
        let hit = map.hit_test_at(43.937, 15.165, now).expect("Sali hit");
        assert!(hit.headline.contains("Zadarska"), "map hit must match the list: {}", hit.headline);
    }

    #[test]
    fn cached_feed_keeps_the_network_fetch_timestamp() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-feed-timestamp-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let now = SystemTime::now();
        let older = now - std::time::Duration::from_secs(7200);
        let newer = now - std::time::Duration::from_secs(3600);
        let epoch = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        save_feed_if_newer(&cache, "IT", older, "<old/>");
        let (_, saved) = cache.load_named::<String>("meteoalarm_feed_IT", 86400).unwrap();
        assert_eq!(epoch(saved), epoch(older));
        save_feed_if_newer(&cache, "IT", newer, "<new/>");
        let (body, saved) = cache.load_named::<String>("meteoalarm_feed_IT", 86400).unwrap();
        assert_eq!(body, "<new/>");
        assert_eq!(epoch(saved), epoch(newer));
        // A slower parallel caller with an older fetch timestamp must not overwrite it.
        save_feed_if_newer(&cache, "IT", older, "<stale/>");
        let (body, saved) = cache.load_named::<String>("meteoalarm_feed_IT", 86400).unwrap();
        assert_eq!(body, "<new/>");
        assert_eq!(epoch(saved), epoch(newer));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_feed_refilters_at_new_coordinates() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-emma-cache-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let xml = include_str!("../../../../tests/fixtures/meteoalarm_italy.xml");
        cache.save_named(&feed_cache_key("IT"), &xml);
        let lazio = cached_alerts(&cache, 42.612, 11.734, 86400).unwrap().0;
        let toscana = cached_alerts(&cache, 42.614, 11.726, 86400).unwrap().0;
        assert!(lazio.alerts.iter().all(|a| a.area_desc.as_deref().unwrap_or("").contains("Lazio")));
        assert!(toscana.alerts.iter().all(|a| a.area_desc.as_deref().unwrap_or("").contains("Toscana")));
        // A few metres of GPS drift still filter the same country feed.
        let a = cached_alerts(&cache, 41.90280, 12.49640, 86400).unwrap().0;
        let b = cached_alerts(&cache, 41.90286, 12.49640, 86400).unwrap().0;
        assert!(!a.alerts.is_empty());
        assert_eq!(a.alerts.len(), b.alerts.len());
        let ids = |r: &AlertsResponse| r.alerts.iter().map(|x| x.id).collect::<Vec<_>>();
        assert_eq!(ids(&a), ids(&b));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_entries_are_marked_and_left_out_of_the_map() {
        let xml = r#"<feed><entry>
            <cap:identifier>X1</cap:identifier>
            <cap:event>Moderate Wind</cap:event>
            <cap:severity>Moderate</cap:severity>
            <cap:onset>2026-12-14T10:00:00+00:00</cap:onset>
            <cap:expires>2026-12-14T18:00:00+00:00</cap:expires>
            <cap:message_type>Cancel</cap:message_type>
            <cap:areaDesc>Test</cap:areaDesc>
            <cap:polygon>53.1,4.8 53.2,4.9 53.1,5.0 53.1,4.8</cap:polygon>
            <title>All clear</title>
        </entry></feed>"#;
        let groups = groups_from_feed(xml, "NL");
        assert_eq!(groups.len(), 1);
        assert!(groups[0].is_cancel);
        // The alert keeps the cancellation flag; the map has no area for it.
        assert!(warning_map_from_feed(xml, "NL", 4.8, Utc::now()).is_empty());
    }
}
