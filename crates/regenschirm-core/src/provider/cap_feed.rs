//! Generic CAP v1.2 RSS/Atom weather warning feeds for African NHMS.
//!
//! Two-step feed design:
//! - a per-country RSS 2.0 or Atom feed lists recent warning links (ClimWeb
//!   `/api/cap/rss.xml` or Algeria ONM Atom CAP);
//! - each new link points to an immutable CAP v1.2 XML document. Parsed,
//!   decimated structures are cached per country (`cap_feed_<ISO>`) and by
//!   link, so unchanged entries are never downloaded again.
//!
//! All countries keep `ProviderId::OpenMeteo` for forecasts, hourly charts and
//! ERA5 history; only official warnings and warning polygons come from these
//! national feeds. Every detail link must pass `trusted_provider_url` against
//! the registry's `base_url`; warnings without polygons are skipped in list
//! and map views.

use crate::api::{Alert, AlertSource, AlertsResponse, ApiResult, parse_ts};
use crate::cache::Cache;
use crate::i18n::{Lang, lang};
use crate::provider::geo;
use crate::provider::http_cache::{FetchedBody, revalidating_get_with_origin_timeout};
use crate::provider::{fnv1a_id, map_ordered, trusted_provider_url, xml};
use crate::warning_map::{WarningArea, WarningMap, WarningPoly, point_in_polys};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant, SystemTime};

const FEED_TIMEOUT: StdDuration = StdDuration::from_secs(8);
/// Total network budget for fetching new CAP detail documents in one refresh;
/// remaining items are picked up by the next refresh.
const CAP_FETCH_BUDGET: StdDuration = StdDuration::from_secs(12);
const FEED_LIMIT: u64 = 2 * 1024 * 1024;
const CAP_LIMIT: u64 = 2 * 1024 * 1024;
const MAX_FEED_ITEMS: usize = 200;
const FEED_MAX_AGE_DAYS: i64 = 30;
const PERSIST_MAX_AGE_SECS: i64 = 30 * 24 * 3600;
const FAILED_TTL_SECS: i64 = 24 * 3600;
const MAX_CACHED_ALERTS: usize = 200;
const MAX_POLYGON_VERTICES: usize = 1500;
const CAP_LINK_WORKERS: usize = 3;
const CACHE_PREFIX: &str = "cap_feed_";

/// Verified national CAP v1.2 warning feed (live-checked, HTTPS, official).
pub(crate) struct CapFeedSpec {
    pub iso: &'static str,
    /// Short sender badge shown in the alert list (e.g. "KMD", "ONM").
    pub short: &'static str,
    /// Attribution label with licence (public domain / CC BY 4.0).
    pub label: &'static str,
    /// Official NMHS portal and trusted prefix for CAP/web links
    /// (scheme + host).
    pub base_url: &'static str,
    /// RSS 2.0 or Atom feed listing CAP documents.
    pub feed_url: &'static str,
}

const FEEDS: &[CapFeedSpec] = &[
    CapFeedSpec {
        iso: "DZ",
        short: "ONM",
        label: "Office National de la Météorologie (ONM Algeria, CC BY 4.0)",
        base_url: "https://ametvigilance.meteo.dz",
        feed_url: "https://ametvigilance.meteo.dz/rss/rss_meteo_dz.xml",
    },
    CapFeedSpec {
        iso: "BF",
        short: "ANAM",
        label: "Agence Nationale de la Météorologie du Burkina Faso (ANAM, public domain)",
        base_url: "https://meteoburkina.bf",
        feed_url: "https://meteoburkina.bf/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "BI",
        short: "IGEBU",
        label: "Institut Géographique du Burundi (IGEBU, public domain)",
        base_url: "https://www.igebu.bi",
        feed_url: "https://www.igebu.bi/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "BJ",
        short: "METEO-BENIN",
        label: "Agence Nationale de la Météorologie (METEO-BENIN, public domain)",
        base_url: "https://www.meteobenin.bj",
        feed_url: "https://www.meteobenin.bj/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "CD",
        short: "METTELSAT",
        label: "Agence Nationale de la Météorologie et de Télédétection par Satellite (METTELSAT, public domain)",
        base_url: "https://meteordcongo.cd",
        feed_url: "https://meteordcongo.cd/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "DJ",
        short: "ANM",
        label: "Agence Nationale de la Météorologie de Djibouti (ANM, public domain)",
        base_url: "https://meteodjibouti.dj",
        feed_url: "https://meteodjibouti.dj/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "ET",
        short: "EMI",
        label: "Ethiopian Meteorological Institute (EMI, public domain)",
        base_url: "https://www.ethiomet.gov.et",
        feed_url: "https://www.ethiomet.gov.et/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "GH",
        short: "GMet",
        label: "Ghana Meteorological Agency (GMet, public domain)",
        base_url: "https://www.meteo.gov.gh",
        feed_url: "https://www.meteo.gov.gh/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "GM",
        short: "DWR",
        label: "Department of Water Resources, The Gambia (public domain)",
        base_url: "https://meteogambia.gm",
        feed_url: "https://meteogambia.gm/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "GN",
        short: "ANM",
        label: "Agence Nationale de la Météorologie (Guinée, public domain)",
        base_url: "https://anmeteo.gov.gn",
        feed_url: "https://anmeteo.gov.gn/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "GW",
        short: "INM-GB",
        label: "Instituto Nacional de Meteorologia da Guiné-Bissau (public domain)",
        base_url: "https://meteoguinebissau.gw",
        feed_url: "https://meteoguinebissau.gw/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "KE",
        short: "KMD",
        label: "Kenya Meteorological Department (KMD, public domain)",
        base_url: "https://meteo.go.ke",
        feed_url: "https://meteo.go.ke/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "KM",
        short: "DMN",
        label: "Direction de la Météorologie Nationale (Comores, public domain)",
        base_url: "https://meteocomores.km",
        feed_url: "https://meteocomores.km/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "LR",
        short: "LMS",
        label: "Liberia Meteorological Service (LMS, public domain)",
        base_url: "https://meteoliberia.com",
        feed_url: "https://meteoliberia.com/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "ML",
        short: "MALI-METEO",
        label: "Agence Nationale de la Météorologie du Mali (MALI-METEO, public domain)",
        base_url: "https://malimeteo.ml",
        feed_url: "https://malimeteo.ml/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "MR",
        short: "ONM",
        label: "Office National de la Météorologie (Mauritanie, public domain)",
        base_url: "https://meteomauritanie.mr",
        feed_url: "https://meteomauritanie.mr/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "SC",
        short: "SMA",
        label: "Seychelles Meteorological Authority (SMA, public domain)",
        base_url: "https://www.meteo.sc",
        feed_url: "https://www.meteo.sc/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "SD",
        short: "SMA",
        label: "Sudan Meteorological Authority (SMA, public domain)",
        base_url: "https://meteosudan.sd",
        feed_url: "https://meteosudan.sd/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "SL",
        short: "SLMet",
        label: "Sierra Leone Meteorological Agency (SLMet, public domain)",
        base_url: "https://slmet.gov.sl",
        feed_url: "https://slmet.gov.sl/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "SO",
        short: "SNMA",
        label: "Somalia National Meteorological Agency (SNMA, public domain)",
        base_url: "https://meteosomalia.so",
        feed_url: "https://meteosomalia.so/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "SS",
        short: "SSMS",
        label: "South Sudan Meteorological Services (SSMS, public domain)",
        base_url: "https://meteosouthsudan.com.ss",
        feed_url: "https://meteosouthsudan.com.ss/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "TD",
        short: "ANAM",
        label: "Agence Nationale de la Météorologie (ANAM Tchad, public domain)",
        base_url: "https://www.meteotchad.org",
        feed_url: "https://www.meteotchad.org/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "TG",
        short: "ANAMET",
        label: "Agence Nationale de la Météorologie du Togo (ANAMET, public domain)",
        base_url: "https://meteotogo.tg",
        feed_url: "https://meteotogo.tg/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "ZM",
        short: "ZMD",
        label: "Zambia Meteorological Department (ZMD, public domain)",
        base_url: "https://zmd.gov.zm",
        feed_url: "https://zmd.gov.zm/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "ZW",
        short: "MSD",
        label: "Meteorological Services Department (MSD Zimbabwe, public domain)",
        base_url: "https://www.weatherzw.org.zw",
        feed_url: "https://www.weatherzw.org.zw/api/cap/rss.xml",
    },
    CapFeedSpec {
        iso: "ID",
        short: "BMKG",
        label: "Badan Meteorologi, Klimatologi, dan Geofisika (BMKG, Data Terbuka)",
        base_url: "https://www.bmkg.go.id",
        feed_url: "https://www.bmkg.go.id/alerts/nowcast/en",
    },
];

pub(crate) fn spec_for_iso(iso: &str) -> Option<&'static CapFeedSpec> {
    FEEDS.iter().find(|spec| spec.iso == iso)
}

pub(crate) fn has_feed(iso: &str) -> bool {
    spec_for_iso(iso).is_some()
}

pub(crate) fn has_feed_for_point(lat: f64, lon: f64) -> bool {
    geo::country_code(lat, lon).is_some_and(has_feed)
}

fn feed_for_point(lat: f64, lon: f64) -> Option<(&'static str, &'static CapFeedSpec)> {
    let iso = geo::country_code(lat, lon)?;
    let spec = spec_for_iso(iso)?;
    Some((spec.iso, spec))
}

pub(crate) fn attribution_for_iso(iso: &str) -> Option<(&'static str, &'static str)> {
    spec_for_iso(iso).map(|spec| (spec.label, spec.base_url))
}

/// Fixed standard UTC offset in minutes (no DST in the 25 African countries
/// and Indonesia). The Democratic Republic of the Congo spans UTC+1
/// (west/central) and UTC+2 (east); everything east of 25°E uses UTC+2.
/// Indonesia spans WIB (UTC+7), WITA (UTC+8) and WIT (UTC+9).
pub(crate) fn fixed_offset_minutes(iso: &str, lon: f64) -> Option<i32> {
    let minutes = match iso {
        "BF" | "GH" | "GM" | "GN" | "GW" | "LR" | "ML" | "MR" | "SL" | "TG" => 0,
        "BJ" | "TD" | "DZ" => 60,
        "ID" => {
            if lon >= 127.0 {
                540
            } else if lon >= 114.5 {
                480
            } else {
                420
            }
        }
        "CD" => {
            if lon > 25.0 {
                120
            } else {
                60
            }
        }
        "BI" | "SD" | "SS" | "ZM" | "ZW" => 120,
        "DJ" | "ET" | "KE" | "KM" | "SO" => 180,
        "SC" => 240,
        _ => return None,
    };
    Some(minutes)
}

fn fixed_offset(iso: &str, lon: f64) -> FixedOffset {
    let minutes = fixed_offset_minutes(iso, lon).unwrap_or(0);
    FixedOffset::east_opt(minutes * 60).unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
}

fn parse_cap_ts(raw: &str) -> Option<DateTime<FixedOffset>> {
    let trimmed = raw.trim();
    if let Some(ts) = parse_ts(trimmed) {
        return Some(ts);
    }
    // Some ClimWeb feeds use RFC 3339's "-00:00" (unknown local offset),
    // which chrono rejects; treat it as UTC.
    let fixed = trimmed.strip_suffix("-00:00").map(|head| format!("{head}+00:00"));
    fixed.as_deref().and_then(parse_ts)
}

fn local_stamp(ts: &str, iso: &str, lon: f64) -> Option<String> {
    let parsed = parse_cap_ts(ts)?;
    Some(parsed.with_timezone(&Utc).with_timezone(&fixed_offset(iso, lon)).to_rfc3339())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

// ---- CAP document model (cached parsed & decimated, never raw XML) ----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CapInfo {
    #[serde(default)]
    language: String,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    headline: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    urgency: Option<String>,
    #[serde(default)]
    onset: Option<String>,
    #[serde(default)]
    effective: Option<String>,
    #[serde(default)]
    expires: Option<String>,
    #[serde(default)]
    area_desc: Option<String>,
    #[serde(default)]
    sender_name: Option<String>,
    #[serde(default)]
    web: Option<String>,
    /// Closed or implicit-closed rings; rings > 1500 vertices are decimated
    /// to 1499 unique points + closing point (`first == last`).
    #[serde(default)]
    polygons: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CapAlert {
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    sender: String,
    #[serde(default)]
    sent: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    msg_type: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    references: Vec<String>,
    #[serde(default)]
    link: String,
    #[serde(default)]
    infos: Vec<CapInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedFeed {
    #[serde(default)]
    alerts: Vec<CapAlert>,
    /// Links whose documents failed to parse, with failure epoch seconds;
    /// retried after `FAILED_TTL_SECS` instead of on every refresh.
    #[serde(default)]
    failed: HashMap<String, i64>,
}

// ---- feed scanning (RSS 2.0 <item> and Atom <entry>) ----

struct FeedItem {
    link: String,
    guid: String,
    published: Option<DateTime<FixedOffset>>,
    expires: Option<DateTime<FixedOffset>>,
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut search = 0usize;
    while let Some(pos) = tag[search..].find(name) {
        let at = search + pos;
        let before_ok = at == 0 || bytes[at - 1].is_ascii_whitespace() || bytes[at - 1] == b':';
        if before_ok {
            let rest = &tag[at + name.len()..];
            if let Some(after_eq) = rest.trim_start().strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if let Some(quote) = after_eq.chars().next() {
                    if quote == '"' || quote == '\'' {
                        let value = &after_eq[1..];
                        if let Some(end) = value.find(quote) {
                            return Some(value[..end].to_string());
                        }
                    }
                }
            }
        }
        search = at + name.len();
    }
    None
}

struct AtomLink {
    href: String,
    kind: String,
    rel: String,
}

fn atom_links(entry: &str) -> Vec<AtomLink> {
    let mut out = Vec::new();
    let mut rest = entry;
    while let Some(pos) = rest.find("<link") {
        let seg = &rest[pos..];
        let Some(end) = seg.find('>') else { break };
        let tag = &seg[..end];
        if let Some(href) = attr_value(tag, "href") {
            let href = xml::unescape(&href);
            let kind = attr_value(tag, "type").unwrap_or_default();
            let rel = attr_value(tag, "rel").unwrap_or_default();
            out.push(AtomLink { href, kind, rel });
        }
        rest = &seg[end + 1..];
    }
    out
}

fn parse_feed_items(body: &str) -> Vec<FeedItem> {
    let items = blocks_local(body, "item");
    if !items.is_empty() {
        return items
            .into_iter()
            .filter_map(|item| {
                let link_text = xml::text(item, "link").unwrap_or_default();
                let guid = xml::text(item, "guid").unwrap_or_default();
                let is_url = |s: &str| s.starts_with("https://") || s.starts_with("http://");
                let link = if is_url(&link_text) {
                    link_text
                } else if is_url(&guid) {
                    guid.clone()
                } else {
                    return None;
                };
                let published = xml::text(item, "pubDate").as_deref().and_then(|raw| {
                    let trimmed = raw.trim();
                    DateTime::parse_from_rfc2822(trimmed)
                        .ok()
                        .or_else(|| parse_cap_ts(trimmed))
                });
                let expires = xml::text(item, "expires").as_deref().and_then(parse_cap_ts);
                Some(FeedItem { link, guid, published, expires })
            })
            .collect();
    }
    let entries = blocks_local(body, "entry");
    entries
        .into_iter()
        .filter_map(|entry| {
            let links = atom_links(entry);
            let usable = || links.iter().filter(|l| !l.rel.trim().eq_ignore_ascii_case("self"));
            let link = usable()
                .find(|l| l.kind.to_ascii_lowercase().contains("cap+xml"))
                .map(|l| l.href.clone())
                .or_else(|| {
                    usable()
                        .find(|l| {
                            let lower = l.href.to_ascii_lowercase();
                            (lower.starts_with("https://") || lower.starts_with("http://"))
                                && lower.ends_with(".xml")
                        })
                        .map(|l| l.href.clone())
                })?;
            let guid = xml::text(entry, "id").unwrap_or_default();
            let published = xml::text(entry, "published")
                .or_else(|| xml::text(entry, "updated"))
                .as_deref()
                .and_then(parse_cap_ts);
            let expires = xml::text(entry, "expires").as_deref().and_then(parse_cap_ts);
            Some(FeedItem { link, guid, published, expires })
        })
        .collect()
}

// ---- CAP XML parsing ----

/// Find all non-nested `<(prefix:)?local ...>...</(prefix:)?local>` blocks.
/// Supports `<cap:info>` (ClimWeb) and unprefixed default-namespace tags
/// (Algeria ONM) without a full XML parser.
fn blocks_local<'a>(xml: &'a str, local: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        let tail = &rest[lt..];
        if tail.starts_with("<![CDATA[") {
            if let Some(end) = tail.find("]]>") {
                rest = &tail[end + 3..];
                continue;
            }
            break;
        }
        let seg = &tail[1..];
        if seg.starts_with('!') || seg.starts_with('?') || seg.starts_with('/') {
            if let Some(gt) = seg.find('>') {
                rest = &seg[gt + 1..];
                continue;
            }
            break;
        }
        let Some(gt) = seg.find('>') else { break };
        let inner = &seg[..gt];
        let raw_name = inner
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let local_name = raw_name.rsplit(':').next().unwrap_or(raw_name);
        if local_name == local && !raw_name.is_empty() && !inner.trim_end().ends_with('/') {
            let close = format!("</{raw_name}>");
            let after = &seg[gt + 1..];
            if let Some(cpos) = after.find(&close) {
                let end = 1 + gt + 1 + cpos + close.len();
                out.push(&rest[lt..lt + end]);
                rest = &rest[lt + end..];
                continue;
            }
        }
        rest = &seg[gt + 1..];
    }
    out
}

fn parse_references(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .filter_map(|part| {
            let mut fields = part.split(',');
            let _sender = fields.next()?;
            let identifier = fields.next()?.trim();
            (!identifier.is_empty()).then(|| identifier.to_string())
        })
        .collect()
}

/// Evenly decimate a ring with more than `max_vertices` points. Always closes
/// the result (`first == last`) and keeps the first/last unique vertices.
fn decimate_ring(ring: Vec<(f64, f64)>, max_vertices: usize) -> Vec<(f64, f64)> {
    if ring.len() <= max_vertices {
        return ring;
    }
    let closed = ring.first() == ring.last();
    let base: &[(f64, f64)] = if closed { &ring[..ring.len() - 1] } else { &ring[..] };
    if base.len() < 3 || max_vertices < 4 {
        return ring;
    }
    let unique = max_vertices - 1;
    let mut out = Vec::with_capacity(max_vertices);
    for i in 0..unique {
        let idx = i * (base.len() - 1) / (unique - 1);
        out.push(base[idx]);
    }
    out.push(base[0]);
    out
}

/// CAP `<circle>` is `lat,lon radius_km`; approximate with a closed 24-gon.
fn parse_circle(raw: &str) -> Option<Vec<(f64, f64)>> {
    let mut parts = raw.split_whitespace();
    let (lat_s, lon_s) = parts.next()?.split_once(',')?;
    let lat: f64 = lat_s.trim().parse().ok()?;
    let lon: f64 = lon_s.trim().parse().ok()?;
    let radius_km: f64 = parts.next()?.trim().parse().ok()?;
    if !lat.is_finite() || !lon.is_finite() || !radius_km.is_finite() || radius_km <= 0.0 {
        return None;
    }
    let radius_lat = radius_km / 111.32;
    let radius_lon = radius_km / (111.32 * lat.to_radians().cos().abs().max(1e-6));
    let mut ring = Vec::with_capacity(25);
    for i in 0..24 {
        let angle = i as f64 * std::f64::consts::TAU / 24.0;
        ring.push((
            lat + radius_lat * angle.sin(),
            lon + radius_lon * angle.cos(),
        ));
    }
    ring.push(ring[0]);
    Some(ring)
}

fn parse_cap_doc(body: &str, link: &str) -> Option<CapAlert> {
    let identifier = xml::text(body, "identifier")?.trim().to_string();
    if identifier.is_empty() {
        return None;
    }
    let sender = xml::text(body, "sender").unwrap_or_default().trim().to_string();
    let sent = xml::text(body, "sent").unwrap_or_default().trim().to_string();
    let status = xml::text(body, "status").unwrap_or_default().trim().to_string();
    let msg_type = xml::text(body, "msgType").unwrap_or_default().trim().to_string();
    let scope = xml::text(body, "scope").unwrap_or_default().trim().to_string();
    let references_raw = xml::text(body, "references").unwrap_or_default();
    let references = parse_references(&references_raw);

    let mut infos = Vec::new();
    for block in blocks_local(body, "info") {
        let areas = blocks_local(block, "area");
        let area_blocks: Vec<&str> = if areas.is_empty() { vec![block] } else { areas };
        let mut polygons = Vec::new();
        let mut area_descs = Vec::new();
        for &area in &area_blocks {
            if let Some(desc) = non_empty(xml::text(area, "areaDesc")) {
                area_descs.push(desc);
            }
            for raw in xml::all(area, "polygon") {
                let ring = xml::polygon_ring(&raw);
                if ring.len() >= 3 {
                    polygons.push(decimate_ring(ring, MAX_POLYGON_VERTICES));
                }
            }
            for raw in xml::all(area, "circle") {
                if let Some(ring) = parse_circle(&raw) {
                    polygons.push(ring);
                }
            }
        }
        let area_desc = if area_descs.is_empty() {
            None
        } else {
            Some(area_descs.join(", "))
        };
        infos.push(CapInfo {
            language: xml::text(block, "language").unwrap_or_default().trim().to_string(),
            event: non_empty(xml::text(block, "event")),
            headline: non_empty(xml::text(block, "headline")),
            description: non_empty(xml::text(block, "description")),
            instruction: non_empty(xml::text(block, "instruction")),
            severity: non_empty(xml::text(block, "severity")),
            urgency: non_empty(xml::text(block, "urgency")),
            onset: non_empty(xml::text(block, "onset")),
            effective: non_empty(xml::text(block, "effective")),
            expires: non_empty(xml::text(block, "expires")),
            area_desc,
            sender_name: non_empty(xml::text(block, "senderName")),
            web: non_empty(xml::text(block, "web")),
            polygons,
        });
    }
    Some(CapAlert {
        identifier,
        sender,
        sent,
        status,
        msg_type,
        scope,
        references,
        link: link.to_string(),
        infos,
    })
}

fn pick_info_for<'a>(infos: &'a [CapInfo], ui_lang: Lang) -> Option<&'a CapInfo> {
    if infos.is_empty() {
        return None;
    }
    let prefer = match ui_lang {
        Lang::Fr => "fr",
        Lang::Es => "es",
        _ => "en",
    };
    infos
        .iter()
        .find(|info| info.language.to_ascii_lowercase().starts_with(prefer))
        .or_else(|| {
            infos
                .iter()
                .find(|info| info.language.to_ascii_lowercase().starts_with("en"))
        })
        .or_else(|| infos.first())
}

/// Polygons from the selected `<info>` block, falling back to the first block
/// with polygons only when the selected language carries none. Using one
/// block avoids painting the same geometry once per language.
fn alert_polygons(alert: &CapAlert, info: &CapInfo) -> Vec<WarningPoly> {
    let rings = if !info.polygons.is_empty() {
        info.polygons.as_slice()
    } else {
        match alert.infos.iter().find(|other| !other.polygons.is_empty()) {
            Some(other) => other.polygons.as_slice(),
            None => return Vec::new(),
        }
    };
    let mut out = Vec::new();
    for ring in rings {
        if ring.len() < 3 {
            continue;
        }
        let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
        let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
        for &(lat, lon) in ring {
            min_lat = min_lat.min(lat);
            max_lat = max_lat.max(lat);
            min_lon = min_lon.min(lon);
            max_lon = max_lon.max(lon);
        }
        out.push(WarningPoly {
            bbox: (min_lat, max_lat, min_lon, max_lon),
            rings: vec![ring.clone()],
        });
    }
    out
}

fn is_public_actual(alert: &CapAlert) -> bool {
    (alert.status.is_empty() || alert.status.eq_ignore_ascii_case("actual"))
        && (alert.scope.is_empty() || alert.scope.eq_ignore_ascii_case("public"))
}

fn active_alerts<'a>(alerts: &'a [CapAlert], now: DateTime<Utc>) -> Vec<&'a CapAlert> {
    let mut cancelled: HashSet<&str> = HashSet::new();
    let mut superseded: HashSet<&str> = HashSet::new();
    for alert in alerts {
        if !is_public_actual(alert) {
            continue;
        }
        let msg = alert.msg_type.to_ascii_lowercase();
        if msg == "cancel" {
            cancelled.insert(alert.identifier.as_str());
            for reference in &alert.references {
                cancelled.insert(reference.as_str());
            }
        } else if msg == "update" {
            for reference in &alert.references {
                superseded.insert(reference.as_str());
            }
        }
    }
    let ui_lang = lang();
    let mut out = Vec::new();
    for alert in alerts {
        let msg = alert.msg_type.to_ascii_lowercase();
        if !matches!(msg.as_str(), "" | "alert" | "update") {
            continue;
        }
        if !is_public_actual(alert) {
            continue;
        }
        if cancelled.contains(alert.identifier.as_str())
            || superseded.contains(alert.identifier.as_str())
        {
            continue;
        }
        let Some(info) = pick_info_for(&alert.infos, ui_lang) else { continue };
        if info
            .urgency
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case("past"))
        {
            continue;
        }
        if info
            .expires
            .as_deref()
            .and_then(parse_cap_ts)
            .is_some_and(|exp| exp.with_timezone(&Utc) <= now)
        {
            continue;
        }
        out.push(alert);
    }
    out
}

fn onset_stamp(alert: &CapAlert, info: &CapInfo, iso: &str, lon: f64) -> String {
    let raw = info
        .onset
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| info.effective.as_deref().filter(|s| !s.trim().is_empty()))
        .or_else(|| (!alert.sent.trim().is_empty()).then_some(alert.sent.as_str()));
    raw.and_then(|ts| local_stamp(ts, iso, lon)).unwrap_or_default()
}

fn alerts_from_feed(
    feed: &CachedFeed,
    iso: &str,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<Alert> {
    let ui_lang = lang();
    let spec = spec_for_iso(iso);
    let short = spec.map(|spec| spec.short).unwrap_or("CAP");
    let base_url = spec.map(|spec| spec.base_url);
    let mut out = Vec::new();
    for alert in active_alerts(&feed.alerts, now) {
        let Some(info) = pick_info_for(&alert.infos, ui_lang) else { continue };
        let polygons = alert_polygons(alert, info);
        if polygons.is_empty() || !point_in_polys(lat, lon, &polygons) {
            continue;
        }
        let severity = super::meteoalarm::severity_from_cap(info.severity.as_deref().unwrap_or(""));
        let onset = onset_stamp(alert, info, iso, lon);
        let expires = info
            .expires
            .as_deref()
            .and_then(|ts| local_stamp(ts, iso, lon));
        let url = match base_url {
            Some(base) => info
                .web
                .as_deref()
                .and_then(|raw| {
                    let raw = raw.trim();
                    trusted_provider_url(base, raw).then(|| raw.to_string())
                })
                .or_else(|| Some(base.to_string())),
            None => None,
        };
        out.push(Alert {
            id: fnv1a_id(&alert.identifier),
            severity: Some(severity.to_string()),
            onset,
            expires,
            event_de: None,
            event_en: info.event.clone(),
            headline_de: None,
            headline_en: info.headline.clone(),
            description_de: None,
            description_en: info.description.clone(),
            instruction_de: None,
            instruction_en: info.instruction.clone(),
            source: AlertSource::Dwd,
            is_civil: Some(false),
            alert_source_label: Some(short.to_string()),
            external_id: Some(alert.identifier.clone()),
            area_desc: info.area_desc.clone(),
            sender_name: info.sender_name.clone().or_else(|| {
                let sender = alert.sender.trim();
                (!sender.is_empty()).then(|| sender.to_string())
            }),
            url,
            is_cancel: false,
            scope: crate::api::WarningScope::Commune,
        });
    }
    out.sort_by(|a, b| {
        crate::alerts::severity_rank(b.severity.as_deref())
            .cmp(&crate::alerts::severity_rank(a.severity.as_deref()))
    });
    out
}

fn warning_map_from_feed(
    feed: &CachedFeed,
    iso: &str,
    lon: f64,
    now: DateTime<Utc>,
) -> Vec<WarningArea> {
    let ui_lang = lang();
    let mut areas = Vec::new();
    for alert in active_alerts(&feed.alerts, now) {
        let Some(info) = pick_info_for(&alert.infos, ui_lang) else { continue };
        let polygons = alert_polygons(alert, info);
        if polygons.is_empty() {
            continue;
        }
        let severity = super::meteoalarm::severity_from_cap(info.severity.as_deref().unwrap_or(""));
        let (r, g, b) = crate::alerts::severity_color(Some(severity));
        let event = info.event.clone().unwrap_or_default();
        let headline = info
            .headline
            .clone()
            .or_else(|| (!event.is_empty()).then(|| event.clone()))
            .unwrap_or_default();
        let onset = onset_stamp(alert, info, iso, lon);
        areas.push(WarningArea {
            event,
            severity: severity.to_string(),
            color: (r, g, b),
            headline,
            description: info.description.clone().unwrap_or_default(),
            instruction: info.instruction.clone(),
            onset: (!onset.is_empty()).then_some(onset),
            expires: info
                .expires
                .as_deref()
                .and_then(|ts| local_stamp(ts, iso, lon)),
            polygons,
            hit_iso: None,
            hit_emma_ids: Vec::new(),
            scope: crate::api::WarningScope::Commune,
            identifier: None,
            area_desc: None,
            sender_name: None,
        });
    }
    areas.sort_by_key(|area| crate::alerts::severity_rank(Some(&area.severity)));
    areas
}

// ---- fetching + persistent / process cache ----

struct MemFeed {
    feed: CachedFeed,
    fetched_at: SystemTime,
}

static MEM_CACHE: OnceLock<Mutex<HashMap<String, MemFeed>>> = OnceLock::new();
static FEED_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn feed_lock(iso: &str) -> Arc<Mutex<()>> {
    let mut map = FEED_LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        map.entry(iso.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

fn mem_get(iso: &str) -> Option<MemFeed> {
    MEM_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(iso)
        .map(|entry| MemFeed {
            feed: entry.feed.clone(),
            fetched_at: entry.fetched_at,
        })
}

fn remember(iso: &str, feed: &CachedFeed, fetched_at: SystemTime) {
    let cell = MEM_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cell.lock().unwrap_or_else(|e| e.into_inner());
    map.insert(
        iso.to_string(),
        MemFeed { feed: feed.clone(), fetched_at },
    );
}

fn load_existing(cache: Option<&Cache>, iso: &str) -> CachedFeed {
    let memory = mem_get(iso);
    let disk = cache.and_then(|cache| {
        cache.load_named::<CachedFeed>(&format!("{CACHE_PREFIX}{iso}"), PERSIST_MAX_AGE_SECS)
    });
    match (memory, disk) {
        (Some(mem), Some((disk_feed, disk_at))) => {
            if disk_at > mem.fetched_at { disk_feed } else { mem.feed }
        }
        (Some(mem), None) => mem.feed,
        (None, Some((disk_feed, _))) => disk_feed,
        (None, None) => CachedFeed::default(),
    }
}

fn persist_if_newer(
    cache: &Cache,
    iso: &str,
    fetched_at: SystemTime,
    feed: &CachedFeed,
    force: bool,
) {
    static WRITTEN: OnceLock<Mutex<HashMap<(std::path::PathBuf, String), SystemTime>>> =
        OnceLock::new();
    let written = WRITTEN.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (cache.base_dir().to_path_buf(), iso.to_string());
    let mut guard = written.lock().unwrap_or_else(|e| e.into_inner());
    if !force && guard.get(&key).is_some_and(|last| *last >= fetched_at) {
        return;
    }
    cache.save_named_at(&format!("{CACHE_PREFIX}{iso}"), fetched_at, feed);
    let entry = guard.entry(key).or_insert(fetched_at);
    if fetched_at > *entry {
        *entry = fetched_at;
    }
}

fn alert_expired_at(alert: &CapAlert, now: DateTime<Utc>) -> bool {
    !alert.infos.is_empty()
        && alert.infos.iter().all(|info| {
            info.expires
                .as_deref()
                .and_then(parse_cap_ts)
                .is_some_and(|exp| exp.with_timezone(&Utc) <= now)
        })
}

fn fetch_and_update(
    cache: Option<&Cache>,
    spec: &CapFeedSpec,
    now: DateTime<Utc>,
) -> ApiResult<(CachedFeed, SystemTime, bool)> {
    let lock = feed_lock(spec.iso);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let fetched: FetchedBody =
        revalidating_get_with_origin_timeout(spec.feed_url, FEED_LIMIT, FEED_TIMEOUT)?;
    let mut existing = load_existing(cache, spec.iso);
    let cutoff = now - Duration::days(FEED_MAX_AGE_DAYS);
    let mut items = parse_feed_items(&fetched.body);
    items.retain(|item| trusted_provider_url(spec.base_url, &item.link));
    items.retain(|item| !item.published.is_some_and(|p| p.with_timezone(&Utc) < cutoff));
    items.retain(|item| !item.expires.is_some_and(|exp| exp.with_timezone(&Utc) <= now));
    items.sort_by(|a, b| match (b.published, a.published) {
        (Some(bp), Some(ap)) => bp.cmp(&ap),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    items.truncate(MAX_FEED_ITEMS);

    let failed_cutoff = now.timestamp() - FAILED_TTL_SECS;
    existing.failed.retain(|_, failed_at| *failed_at >= failed_cutoff);
    let current_links: HashSet<&str> = items.iter().map(|item| item.link.as_str()).collect();
    existing.failed.retain(|link, _| current_links.contains(link.as_str()));

    let known: HashSet<String> = existing
        .alerts
        .iter()
        .flat_map(|alert| {
            std::iter::once(alert.link.clone()).chain(std::iter::once(alert.identifier.clone()))
        })
        .filter(|s| !s.is_empty())
        .collect();
    let to_fetch: Vec<&FeedItem> = items
        .iter()
        .filter(|item| {
            !existing.failed.contains_key(&item.link)
                && !known.contains(&item.link)
                && (item.guid.is_empty() || !known.contains(&item.guid))
        })
        .collect();
    let deadline = Instant::now() + CAP_FETCH_BUDGET;
    let outcomes = map_ordered(&to_fetch, CAP_LINK_WORKERS, |item| {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return (false, false, None);
        }
        let timeout = remaining.min(FEED_TIMEOUT);
        match crate::api::get_bytes_url_timeout(&item.link, &[], CAP_LIMIT, timeout) {
            Ok(bytes) => {
                let body = String::from_utf8_lossy(&bytes);
                (true, true, parse_cap_doc(&body, &item.link))
            }
            Err(_) => (true, false, None),
        }
    });
    let (mut attempted, mut fetched_ok, mut changed) = (0usize, 0usize, false);
    for (item, (was_attempted, ok, alert)) in to_fetch.iter().zip(outcomes) {
        if was_attempted {
            attempted += 1;
        }
        if ok {
            fetched_ok += 1;
        }
        if let Some(alert) = alert {
            existing.failed.remove(&alert.link);
            existing
                .alerts
                .retain(|a| a.link != alert.link && a.identifier != alert.identifier);
            existing.alerts.push(alert);
            changed = true;
        } else if ok {
            // Downloaded but unparsable: retry after FAILED_TTL_SECS, not every refresh.
            existing.failed.insert(item.link.clone(), now.timestamp());
            changed = true;
        }
    }
    if attempted > 0 && fetched_ok == 0 && existing.alerts.is_empty() {
        return Err(format!("CAP warning documents for {} could not be fetched", spec.iso));
    }
    existing.alerts.retain(|alert| {
        parse_cap_ts(&alert.sent)
            .map(|t| t.with_timezone(&Utc) >= cutoff)
            .unwrap_or(true)
    });
    existing.alerts.sort_by(|a, b| {
        let active = |alert: &CapAlert| !alert_expired_at(alert, now);
        active(b).cmp(&active(a)).then_with(|| {
            parse_cap_ts(&b.sent)
                .map(|t| t.timestamp())
                .cmp(&parse_cap_ts(&a.sent).map(|t| t.timestamp()))
        })
    });
    existing.alerts.truncate(MAX_CACHED_ALERTS);
    remember(spec.iso, &existing, fetched.fetched_at);
    if let Some(cache) = cache {
        persist_if_newer(cache, spec.iso, fetched.fetched_at, &existing, changed);
    }
    Ok((existing, fetched.fetched_at, changed))
}

fn empty_alerts() -> AlertsResponse {
    AlertsResponse {
        alerts: Vec::new(),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    }
}

pub(crate) fn alerts(lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let Some((iso, spec)) = feed_for_point(lat, lon) else {
        return Ok(empty_alerts());
    };
    let now = Utc::now();
    let (feed, _, _) = fetch_and_update(None, spec, now)?;
    Ok(AlertsResponse {
        alerts: alerts_from_feed(&feed, iso, lat, lon, now),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

pub(crate) fn alerts_cached(cache: &Cache, lat: f64, lon: f64) -> ApiResult<AlertsResponse> {
    let Some((iso, spec)) = feed_for_point(lat, lon) else {
        return Ok(empty_alerts());
    };
    let now = Utc::now();
    let (feed, _, _) = fetch_and_update(Some(cache), spec, now)?;
    Ok(AlertsResponse {
        alerts: alerts_from_feed(&feed, iso, lat, lon, now),
        location: None,
        civil_failed: false,
        civil_fetched_at: None,
    })
}

pub(crate) fn cached_alerts(
    cache: &Cache,
    lat: f64,
    lon: f64,
    max_age_secs: i64,
) -> Option<(AlertsResponse, SystemTime)> {
    let (iso, _) = feed_for_point(lat, lon)?;
    let now = Utc::now();
    if let Some(mem) = mem_get(iso) {
        if SystemTime::now()
            .duration_since(mem.fetched_at)
            .ok()
            .is_some_and(|age| age.as_secs() as i64 <= max_age_secs)
        {
            return Some((
                AlertsResponse {
                    alerts: alerts_from_feed(&mem.feed, iso, lat, lon, now),
                    location: None,
                    civil_failed: false,
                    civil_fetched_at: None,
                },
                mem.fetched_at,
            ));
        }
    }
    let (feed, saved) =
        cache.load_named::<CachedFeed>(&format!("{CACHE_PREFIX}{iso}"), max_age_secs)?;
    remember(iso, &feed, saved);
    Some((
        AlertsResponse {
            alerts: alerts_from_feed(&feed, iso, lat, lon, now),
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        },
        saved,
    ))
}

fn warning_map_inner(
    cache: Option<&Cache>,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> ApiResult<WarningMap> {
    let Some((iso, spec)) = feed_for_point(lat, lon) else {
        return Ok(WarningMap::default());
    };
    let (feed, _, _) = fetch_and_update(cache, spec, now)?;
    Ok(WarningMap { areas: warning_map_from_feed(&feed, iso, lon, now) })
}

pub(crate) fn warning_map(lat: f64, lon: f64, now: DateTime<Utc>) -> ApiResult<WarningMap> {
    warning_map_inner(None, lat, lon, now)
}

pub(crate) fn warning_map_cached(
    cache: &Cache,
    lat: f64,
    lon: f64,
    now: DateTime<Utc>,
) -> ApiResult<WarningMap> {
    warning_map_inner(Some(cache), lat, lon, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> DateTime<Utc> {
        parse_cap_ts(value).unwrap().with_timezone(&Utc)
    }

    fn feed_from_xml(xml: &str, link: &str) -> CachedFeed {
        CachedFeed { alerts: vec![parse_cap_doc(xml, link).expect("cap alert")], ..Default::default() }
    }

    #[test]
    fn registry_has_unique_https_feeds() {
        assert_eq!(FEEDS.len(), 26);
        let mut seen = HashSet::new();
        for spec in FEEDS {
            assert!(seen.insert(spec.iso), "duplicate ISO {}", spec.iso);
            assert!(spec.feed_url.starts_with("https://"), "{}", spec.feed_url);
            assert!(spec.base_url.starts_with("https://"), "{}", spec.base_url);
            assert!(
                trusted_provider_url(spec.base_url, spec.feed_url),
                "feed {} not under base {}",
                spec.feed_url,
                spec.base_url
            );
            assert!(!spec.label.trim().is_empty());
            assert!(!spec.short.trim().is_empty());
        }
        assert_eq!(spec_for_iso("KE").map(|s| s.iso), Some("KE"));
        assert_eq!(spec_for_iso("ID").map(|s| s.iso), Some("ID"));
        assert!(has_feed("DZ"));
        assert!(!has_feed("ZA"));
        assert!(!has_feed("MW"));
        assert!(!has_feed("CG"));
    }

    #[test]
    fn parses_climweb_rss_and_atom_cap_links() {
        let rss = include_str!("../../../../tests/fixtures/cap_climweb_rss_ke.xml");
        let items = parse_feed_items(rss);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].link, "https://meteo.go.ke/api/cap/280f6078-8146-48bb-90ca-6985486fcfd3.xml");
        assert_eq!(items[0].guid, "urn:oid:2.49.0.1.404.0.2026.10.24.15.47.0");
        assert!(items[0].published.is_some());

        let atom = include_str!("../../../../tests/fixtures/cap_atom_dz.xml");
        let items = parse_feed_items(atom);
        assert_eq!(items.len(), 2);
        // Must pick the application/cap+xml link, never rel="self" or rel="alternate".
        assert!(items[0].link.starts_with("https://ametvigilance.meteo.dz/CAPs/"));
        assert_eq!(items[0].guid, "urn:oid:2.49.0.1.12.0.2026.12.21.5.6.38.174923");
        assert_eq!(parse_feed_items("<feed></feed>").len(), 0);

        // Entries/items with attributes still parse, and a fallback .xml link
        // with rel="self" is ignored.
        let attrs = r#"<rss><channel><item rdf:about="x"><link>https://meteo.go.ke/api/cap/a.xml</link></item></channel></rss>"#;
        let items = parse_feed_items(attrs);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].link, "https://meteo.go.ke/api/cap/a.xml");

        let only_self = r#"<feed><entry xml:lang="fr"><id>x</id><link rel="self" type="application/atom+xml" href="https://ametvigilance.meteo.dz/rss/rss_meteo_dz.xml"/></entry></feed>"#;
        assert!(parse_feed_items(only_self).is_empty());
        let with_cap = r#"<feed><entry xml:lang="fr"><id>a</id><link href = "https://ametvigilance.meteo.dz/CAPs/a.xml" type="application/cap+xml" /></entry></feed>"#;
        let items = parse_feed_items(with_cap);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].link, "https://ametvigilance.meteo.dz/CAPs/a.xml");
    }

    #[test]
    fn untrusted_links_are_rejected_by_spec_prefix() {
        let spec = spec_for_iso("KE").unwrap();
        assert!(trusted_provider_url(spec.base_url, "https://meteo.go.ke/api/cap/a.xml"));
        assert!(!trusted_provider_url(spec.base_url, "https://evil.example/api/cap/a.xml"));
        assert!(!trusted_provider_url(spec.base_url, "http://meteo.go.ke/api/cap/a.xml"));
        assert!(!trusted_provider_url(spec.base_url, "https://meteo.go.ke/api/cap/../x"));
    }

    #[test]
    fn language_selection_prefers_ui_language_then_english_then_first() {
        let xml = include_str!("../../../../tests/fixtures/cap_dz_cap.xml");
        let alert = parse_cap_doc(xml, "https://ametvigilance.meteo.dz/CAPs/x.xml").unwrap();
        assert_eq!(alert.infos.len(), 3);
        let fr = pick_info_for(&alert.infos, Lang::Fr).unwrap();
        assert!(fr.language.starts_with("fr"));
        assert_eq!(fr.event.as_deref(), Some("PLUIE"));
        assert!(fr.instruction.as_deref().unwrap_or("").contains("prudence"));
        let en = pick_info_for(&alert.infos, Lang::En).unwrap();
        assert!(en.language.starts_with("en"));
        assert_eq!(en.event.as_deref(), Some("RAIN"));
        let de = pick_info_for(&alert.infos, Lang::De).unwrap();
        assert!(de.language.starts_with("en"), "German UI falls back to English");
        let only_fr = vec![CapInfo { language: "fr".into(), event: Some("Pluie".into()), ..Default::default() }];
        assert_eq!(pick_info_for(&only_fr, Lang::En).unwrap().event.as_deref(), Some("Pluie"));
    }

    #[test]
    fn active_filters_status_scope_urgency_expiry_and_polygonless() {
        let xml = include_str!("../../../../tests/fixtures/cap_climweb_cap_bi_active.xml");
        let alert = parse_cap_doc(xml, "https://www.igebu.bi/api/cap/a.xml").unwrap();
        let feed = CachedFeed { alerts: vec![alert], ..Default::default() };
        let now = at("2026-12-20T12:00:00Z");
        assert_eq!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).len(), 1);
        // Outside the polygon (Nairobi) nothing matches.
        assert!(alerts_from_feed(&feed, "BI", -1.286, 36.817, now).is_empty());
        // After expiry nothing is active.
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, at("2100-01-01T00:00:00Z")).is_empty());

        let test_msg = r#"<cap:alert xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2">
            <cap:identifier>t1</cap:identifier><cap:sender>s</cap:sender><cap:sent>2026-12-20T10:00:00Z</cap:sent>
            <cap:status>Test</cap:status><cap:msgType>Alert</cap:msgType><cap:scope>Public</cap:scope>
            <cap:info><cap:language>en</cap:language><cap:event>Wind</cap:event><cap:severity>Minor</cap:severity>
            <cap:onset>2026-12-20T10:00:00Z</cap:onset><cap:expires>2026-12-21T10:00:00Z</cap:expires>
            <cap:area><cap:areaDesc>All</cap:areaDesc><cap:polygon>-3.5,29 0,29 0,30 -3.5,30</cap:polygon></cap:area></cap:info></cap:alert>"#;
        let mut feed = feed_from_xml(test_msg, "https://www.igebu.bi/api/cap/t1.xml");
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).is_empty());
        feed.alerts[0].status = "Actual".into();
        assert_eq!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).len(), 1);
        feed.alerts[0].infos[0].urgency = Some("Past".into());
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).is_empty());
        feed.alerts[0].infos[0].urgency = None;
        // Polygonless alerts are skipped for list and map.
        feed.alerts[0].infos[0].polygons.clear();
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).is_empty());
        assert!(warning_map_from_feed(&feed, "BI", 29.362, now).is_empty());
    }

    #[test]
    fn cancel_and_update_references_resolve() {
        let alert = parse_cap_doc(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_bi_active.xml"),
            "https://www.igebu.bi/api/cap/a.xml",
        )
        .unwrap();
        let cancel = parse_cap_doc(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_cancel.xml"),
            "https://www.igebu.bi/api/cap/c.xml",
        )
        .unwrap();
        let feed = CachedFeed { alerts: vec![alert.clone(), cancel], ..Default::default() };
        let now = at("2026-12-20T11:00:00Z");
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).is_empty());

        let update = parse_cap_doc(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_update.xml"),
            "https://www.igebu.bi/api/cap/u.xml",
        )
        .unwrap();
        let feed = CachedFeed { alerts: vec![alert, update], ..Default::default() };
        let active = alerts_from_feed(&feed, "BI", -3.382, 29.362, now);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].external_id.as_deref(), Some("bi-update"));
        assert_eq!(active[0].severity.as_deref(), Some("severe"));
    }

    #[test]
    fn onset_fallback_and_local_offsets() {
        let gn = include_str!("../../../../tests/fixtures/cap_climweb_cap_gn_no_onset.xml");
        let alert = parse_cap_doc(gn, "https://anmeteo.gov.gn/api/cap/a.xml").unwrap();
        let feed = CachedFeed { alerts: vec![alert], ..Default::default() };
        let now = at("2026-12-15T12:00:00Z");
        let alerts = alerts_from_feed(&feed, "GN", 9.641, -13.578, now);
        assert_eq!(alerts.len(), 1);
        // Missing onset -> effective, fixed UTC+0.
        assert!(alerts[0].onset.ends_with("+00:00"), "{}", alerts[0].onset);
        assert!(alerts[0].onset.starts_with("2026-12-15T01:30:00"), "{}", alerts[0].onset);

        let ml = include_str!("../../../../tests/fixtures/cap_climweb_cap_ml_microsec.xml");
        let alert = parse_cap_doc(ml, "https://malimeteo.ml/api/cap/a.xml").unwrap();
        assert_eq!(alert.sent, "2026-09-23T15:09:53.959000-00:00");
        assert!(local_stamp(&alert.sent, "ML", -8.0).is_some());

        let ke = feed_from_xml(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_ke.xml"),
            "https://meteo.go.ke/api/cap/k.xml",
        );
        let ke_now = at("2026-10-25T12:00:00Z");
        let alerts = alerts_from_feed(&ke, "KE", -1.286, 36.817, ke_now);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].onset.ends_with("+03:00"), "{}", alerts[0].onset);
        assert!(alerts[0].expires.as_deref().unwrap_or("").ends_with("+03:00"));
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("KMD"));
        assert_eq!(alerts[0].is_civil, Some(false));

        assert_eq!(fixed_offset_minutes("SC", 55.45), Some(240));
        assert_eq!(fixed_offset_minutes("SD", 32.5), Some(120));
        assert_eq!(fixed_offset_minutes("DZ", 3.0), Some(60));
        assert_eq!(fixed_offset_minutes("CD", 15.3), Some(60));
        assert_eq!(fixed_offset_minutes("CD", 27.5), Some(120));
        assert_eq!(fixed_offset_minutes("ID", 106.8), Some(420));
        assert_eq!(fixed_offset_minutes("ID", 114.4), Some(420));
        assert_eq!(fixed_offset_minutes("ID", 114.5), Some(480));
        assert_eq!(fixed_offset_minutes("ID", 114.5944), Some(480));
        assert_eq!(fixed_offset_minutes("ID", 120.0), Some(480));
        assert_eq!(fixed_offset_minutes("ID", 140.7), Some(540));
        assert_eq!(fixed_offset_minutes("FR", 2.0), None);
    }

    #[test]
    fn large_polygon_is_decimated_and_remains_closed() {
        let n = 1600usize;
        let mut ring: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let angle = i as f64 * std::f64::consts::TAU / n as f64;
                (-3.38 + 0.4 * angle.sin(), 29.36 + 0.4 * angle.cos())
            })
            .collect();
        ring.push(ring[0]);
        assert_eq!(ring.len(), n + 1);
        let decimated = decimate_ring(ring, MAX_POLYGON_VERTICES);
        assert!(decimated.len() <= MAX_POLYGON_VERTICES, "{}", decimated.len());
        assert_eq!(decimated.first(), decimated.last());
        assert!(point_in_polys(-3.38, 29.36, &[WarningPoly {
            bbox: (-3.8, -2.9, 28.9, 29.8),
            rings: vec![decimated.clone()],
        }]));

        let polygon_text = decimated
            .iter()
            .map(|(lat, lon)| format!("{lat},{lon}"))
            .collect::<Vec<_>>()
            .join(" ");
        let xml = format!(
            r#"<cap:alert xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2">
              <cap:identifier>big</cap:identifier><cap:sender>s</cap:sender><cap:sent>2026-12-20T10:00:00Z</cap:sent>
              <cap:status>Actual</cap:status><cap:msgType>Alert</cap:msgType><cap:scope>Public</cap:scope>
              <cap:info><cap:language>fr</cap:language><cap:event>Pluie</cap:event><cap:severity>Moderate</cap:severity>
              <cap:onset>2026-12-20T10:00:00Z</cap:onset><cap:expires>2026-12-21T10:00:00Z</cap:expires>
              <cap:area><cap:areaDesc>Grand</cap:areaDesc><cap:polygon>{polygon_text}</cap:polygon></cap:area></cap:info></cap:alert>"#
        );
        let alert = parse_cap_doc(&xml, "https://www.igebu.bi/api/cap/big.xml").unwrap();
        assert_eq!(alert.infos[0].polygons.len(), 1);
        assert!(alert.infos[0].polygons[0].len() <= MAX_POLYGON_VERTICES);
        assert_eq!(alert.infos[0].polygons[0].first(), alert.infos[0].polygons[0].last());
    }

    #[test]
    fn circle_and_cdata_are_supported() {
        let xml = r#"<alert xmlns="urn:oasis:names:tc:emergency:cap:1.2">
            <identifier>c1</identifier><sender>s</sender><sent>2026-12-20T10:00:00Z</sent>
            <status>Actual</status><msgType>Alert</msgType><scope>Public</scope>
            <info><language>en</language><event>Storm</event><severity>Severe</severity>
            <onset>2026-12-20T10:00:00Z</onset><expires>2026-12-21T10:00:00Z</expires>
            <description><![CDATA[<b>Strong</b> wind & rain]]></description>
            <area><areaDesc>Circle</areaDesc><circle>-3.382,29.362 50</circle></area></info></alert>"#;
        let alert = parse_cap_doc(xml, "https://www.igebu.bi/api/cap/c.xml").unwrap();
        assert_eq!(alert.infos[0].description.as_deref(), Some("<b>Strong</b> wind & rain"));
        assert_eq!(alert.infos[0].polygons.len(), 1);
        assert_eq!(alert.infos[0].polygons[0].len(), 25);
        assert_eq!(alert.infos[0].polygons[0].first(), alert.infos[0].polygons[0].last());
        let feed = CachedFeed { alerts: vec![alert], ..Default::default() };
        let now = at("2026-12-20T11:00:00Z");
        assert_eq!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).len(), 1);
        assert!(alerts_from_feed(&feed, "BI", -1.286, 36.817, now).is_empty());
    }

    #[test]
    fn parsed_cache_roundtrips_without_raw_xml_and_refilters_at_point() {
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-cap-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let xml = include_str!("../../../../tests/fixtures/cap_climweb_cap_bi_active.xml");
        let alert = parse_cap_doc(xml, "https://www.igebu.bi/api/cap/bi.xml").unwrap();
        let feed = CachedFeed { alerts: vec![alert], ..Default::default() };
        let fetched = SystemTime::now();
        persist_if_newer(&cache, "BI", fetched, &feed, true);

        let raw = std::fs::read_to_string(dir.join("data/cap_feed_BI.json")).unwrap();
        assert!(!raw.contains("<cap:alert"), "cache must store parsed structures, not raw XML");
        assert!(raw.contains("polygons"));
        let (stored, _) = cache.load_named::<CachedFeed>("cap_feed_BI", 3600).unwrap();
        assert_eq!(stored.alerts.len(), 1);

        // Save a second older write: persist_if_newer keeps the newest timestamp.
        let older = fetched - StdDuration::from_secs(3600);
        persist_if_newer(&cache, "BI", older, &CachedFeed::default(), false);
        assert_eq!(cache.load_named::<CachedFeed>("cap_feed_BI", 3600).unwrap().0.alerts.len(), 1);
        // A forced write with the same timestamp still persists newly added alerts.
        persist_if_newer(&cache, "BI", fetched, &CachedFeed::default(), true);
        assert_eq!(cache.load_named::<CachedFeed>("cap_feed_BI", 3600).unwrap().0.alerts.len(), 0);
        persist_if_newer(&cache, "BI", fetched, &feed, true);

        // cached_alerts re-filters at the point and uses the in-process cache.
        let (resp, _) = cached_alerts(&cache, -3.382, 29.362, 3600).expect("cached alerts");
        assert_eq!(resp.alerts.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attribution_and_capabilities_point_to_national_feed() {
        let ke = attribution_for_iso("KE").unwrap();
        assert!(ke.0.contains("Kenya Meteorological Department"));
        assert_eq!(ke.1, "https://meteo.go.ke");
        let dz = attribution_for_iso("DZ").unwrap();
        assert!(dz.0.contains("CC BY 4.0"));
        assert!(attribution_for_iso("FR").is_none());
    }

    #[test]
    #[ignore = "network: live ClimWeb (Kenya) and ONM Algeria CAP feeds"]
    fn live_cap_feeds_parse_kenya_and_algeria() {
        let _ = alerts(-1.286, 36.817).expect("Kenya ClimWeb feed and CAP documents parse");
        let _ = warning_map(-1.286, 36.817, Utc::now()).expect("Kenya CAP warning map parses");
        let dz = alerts(36.753, 3.058).expect("Algeria Atom CAP feed parses");
        assert!(dz.alerts.iter().all(|a| !a.is_cancel));
        let _ = warning_map(36.753, 3.058, Utc::now()).expect("Algeria CAP warning map parses");
    }

    #[test]
    fn arabic_and_algerian_feeds_produce_alerts_and_map_areas() {
        let sd = feed_from_xml(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_sd_ar.xml"),
            "https://meteosudan.sd/api/cap/sd.xml",
        );
        let now = at("2026-12-15T12:00:00Z");
        let alerts = alerts_from_feed(&sd, "SD", 15.500, 32.560, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].event_en.as_deref(), Some("موجة باردة"));
        assert!(alerts[0].headline_en.as_deref().unwrap_or("").contains("درجات الحرارة"));
        assert!(alerts[0].instruction_en.as_deref().unwrap_or("").contains("الاحتياطات"));
        assert_eq!(alerts[0].severity.as_deref(), Some("severe"));
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("SMA"));
        assert!(alerts[0].onset.ends_with("+02:00"));
        assert!(alerts[0].area_desc.as_deref().unwrap_or("").contains("الخرطوم"));
        let map = warning_map_from_feed(&sd, "SD", 32.56, now);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].severity, "severe");
        assert!(alerts_from_feed(&sd, "SD", -1.286, 36.817, now).is_empty());

        let dz = feed_from_xml(
            include_str!("../../../../tests/fixtures/cap_dz_cap.xml"),
            "https://ametvigilance.meteo.dz/CAPs/x.xml",
        );
        let dz_now = at("2026-12-21T06:30:00Z");
        let alerts = alerts_from_feed(&dz, "DZ", 36.753, 3.058, dz_now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].event_en.as_deref(), Some("RAIN"));
        assert!(alerts[0].instruction_en.as_deref().unwrap_or("").contains("cautious"));
        assert!(alerts[0].onset.ends_with("+01:00"), "{}", alerts[0].onset);
        assert_eq!(alerts[0].alert_source_label.as_deref(), Some("ONM"));
        // Untrusted external <web> hosts (here www.meteo.dz vs the feed host)
        // fall back to the official portal instead of opening arbitrary links.
        assert_eq!(alerts[0].url.as_deref(), Some("https://ametvigilance.meteo.dz"));
        let map = warning_map_from_feed(&dz, "DZ", 3.058, dz_now);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].polygons.len(), 1, "one polygon per warning, not one per language");
        assert!(alerts_from_feed(&dz, "DZ", 36.753, 3.058, at("2026-12-21T10:00:00Z")).is_empty());
    }

    #[test]
    fn test_exercise_and_non_public_messages_cannot_cancel_active_warnings() {
        let alert = parse_cap_doc(
            include_str!("../../../../tests/fixtures/cap_climweb_cap_bi_active.xml"),
            "https://www.igebu.bi/api/cap/a.xml",
        )
        .unwrap();
        let cancel_xml = |status: &str, scope: &str, msg_type: &str| {
            format!(
                r#"<cap:alert xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2">
                  <cap:identifier>cancel-1</cap:identifier><cap:status>{status}</cap:status>
                  <cap:msgType>{msg_type}</cap:msgType><cap:scope>{scope}</cap:scope>
                  <cap:references>s,urn:oid:bi-alert-1,2026-12-14T11:28:00+02:00</cap:references>
                </cap:alert>"#
            )
        };
        let now = at("2026-12-20T12:00:00Z");
        for (status, scope, msg_type) in [
            ("Test", "Public", "Cancel"),
            ("Exercise", "Public", "Cancel"),
            ("Actual", "Private", "Cancel"),
            ("Actual", "Public", "Ack"),
        ] {
            let cancel = parse_cap_doc(&cancel_xml(status, scope, msg_type), "https://www.igebu.bi/api/cap/c.xml")
                .unwrap();
            let feed = CachedFeed { alerts: vec![alert.clone(), cancel], ..Default::default() };
            assert_eq!(
                alerts_from_feed(&feed, "BI", -3.382, 29.362, now).len(),
                1,
                "{status}/{scope}/{msg_type} must not cancel an active warning"
            );
        }
        let real_cancel = parse_cap_doc(&cancel_xml("Actual", "Public", "Cancel"), "https://www.igebu.bi/api/cap/c.xml")
            .unwrap();
        let feed = CachedFeed { alerts: vec![alert, real_cancel], ..Default::default() };
        assert!(alerts_from_feed(&feed, "BI", -3.382, 29.362, now).is_empty());
    }

    #[test]
    fn decimation_boundary_keeps_1500_vertex_ring_and_truncates_1501() {
        let make = |n: usize| {
            let mut ring: Vec<(f64, f64)> = (0..n)
                .map(|i| {
                    let angle = i as f64 * std::f64::consts::TAU / n as f64;
                    (-3.38 + 0.4 * angle.sin(), 29.36 + 0.4 * angle.cos())
                })
                .collect();
            ring.push(ring[0]);
            ring
        };
        let at_limit = make(1499);
        assert_eq!(at_limit.len(), MAX_POLYGON_VERTICES);
        assert_eq!(decimate_ring(at_limit.clone(), MAX_POLYGON_VERTICES), at_limit);
        let over = make(1500);
        assert_eq!(over.len(), MAX_POLYGON_VERTICES + 1);
        let decimated = decimate_ring(over, MAX_POLYGON_VERTICES);
        assert_eq!(decimated.len(), MAX_POLYGON_VERTICES);
        assert_eq!(decimated.first(), decimated.last());
    }

    fn serve_http(
        listener: std::net::TcpListener,
        responses: Vec<(String, u16, String)>,
    ) -> std::thread::JoinHandle<Vec<String>> {
        use std::io::{Read, Write};
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..responses.len() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    head.push(byte[0]);
                }
                let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.push(path.clone());
                let (status, body) = responses
                    .iter()
                    .find(|(p, _, _)| p == &path)
                    .map(|(_, s, b)| (*s, b.clone()))
                    .unwrap_or((404, String::new()));
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let reply = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
            seen
        })
    }

    #[test]
    fn fetch_and_update_trusts_links_skips_known_docs_and_reports_total_failure() {
        let gap_xml = r#"<cap:alert xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2">
          <cap:identifier>mock-1</cap:identifier><cap:sender>s</cap:sender>
          <cap:sent>2026-12-20T10:00:00Z</cap:sent><cap:status>Actual</cap:status>
          <cap:msgType>Alert</cap:msgType><cap:scope>Public</cap:scope>
          <cap:info><cap:language>en</cap:language><cap:event>Rain</cap:event>
          <cap:severity>Moderate</cap:severity><cap:onset>2026-12-20T10:00:00Z</cap:onset>
          <cap:expires>2026-12-21T10:00:00Z</cap:expires>
          <cap:area><cap:areaDesc>A</cap:areaDesc>
          <cap:polygon>-3.8,29.0 -3.8,29.8 -3.0,29.8 -3.0,29.0 -3.8,29.0</cap:polygon>
          </cap:area></cap:info></cap:alert>"#;

        // Successful feed: untrusted link is filtered before any request, and
        // a second update reuses the cached feed and skips the known document.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Box::leak(format!("http://{}", listener.local_addr().unwrap()).into_boxed_str());
        let feed = format!(
            r#"<rss version="2.0"><channel>
              <item><link>{base}/ok.xml</link><pubDate>Sun, 20 Dec 2026 10:00:00 +0000</pubDate></item>
              <item><link>{base}/../evil.xml</link><pubDate>Sun, 20 Dec 2026 10:00:00 +0000</pubDate></item>
            </channel></rss>"#
        );
        let handle = serve_http(
            listener,
            vec![("/feed.xml".into(), 200, feed), ("/ok.xml".into(), 200, gap_xml.into())],
        );
        let spec = CapFeedSpec {
            iso: "TS",
            short: "TST",
            label: "Test",
            base_url: base,
            feed_url: Box::leak(format!("{base}/feed.xml").into_boxed_str()),
        };
        let dir = std::env::temp_dir().join(format!("regenschirm-cap-fetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let now = at("2026-12-20T12:00:00Z");
        let (feed1, at1, added1) = fetch_and_update(Some(&cache), &spec, now).unwrap();
        assert_eq!(feed1.alerts.len(), 1);
        assert_eq!(feed1.alerts[0].identifier, "mock-1");
        assert!(added1);
        let (feed2, at2, added2) = fetch_and_update(Some(&cache), &spec, now).unwrap();
        assert_eq!(feed2.alerts.len(), 1);
        assert_eq!(at1, at2);
        assert!(!added2);
        let seen = handle.join().unwrap();
        assert_eq!(seen, vec!["/feed.xml".to_string(), "/ok.xml".to_string()]);

        // All new downloads fail while the cache is empty: report an error
        // instead of silently returning "no warnings".
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fail_base = Box::leak(format!("http://{}", listener.local_addr().unwrap()).into_boxed_str());
        let failing_feed = format!(
            r#"<rss version="2.0"><channel>
              <item><link>{fail_base}/broken.xml</link><pubDate>Sun, 20 Dec 2026 10:00:00 +0000</pubDate></item>
            </channel></rss>"#
        );
        let fail_handle = serve_http(
            listener,
            vec![
                ("/feed.xml".into(), 200, failing_feed),
                ("/broken.xml".into(), 500, String::new()),
            ],
        );
        let fail_spec = CapFeedSpec {
            iso: "TF",
            short: "TST",
            label: "Test",
            base_url: fail_base,
            feed_url: Box::leak(format!("{fail_base}/feed.xml").into_boxed_str()),
        };
        assert!(fetch_and_update(None, &fail_spec, now).is_err());
        assert_eq!(fail_handle.join().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fetch_and_update_negative_caches_unparsable_documents() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Box::leak(format!("http://{}", listener.local_addr().unwrap()).into_boxed_str());
        let feed = format!(
            r#"<rss version="2.0"><channel>
              <item><link>{base}/bad.xml</link><pubDate>Sun, 20 Dec 2026 10:00:00 +0000</pubDate></item>
            </channel></rss>"#
        );
        // Only one feed + one bad-document request are expected: the second
        // update serves the feed from the HTTP cache and skips the bad link.
        let handle = serve_http(
            listener,
            vec![
                ("/feed.xml".into(), 200, feed),
                ("/bad.xml".into(), 200, "<alert><event>no identifier</event></alert>".into()),
            ],
        );
        let spec = CapFeedSpec {
            iso: "TB",
            short: "TST",
            label: "Test",
            base_url: base,
            feed_url: Box::leak(format!("{base}/feed.xml").into_boxed_str()),
        };
        let now = at("2026-12-20T12:00:00Z");
        let (feed1, _, changed1) = fetch_and_update(None, &spec, now).unwrap();
        assert!(feed1.alerts.is_empty());
        assert_eq!(feed1.failed.len(), 1);
        assert!(changed1);
        let (feed2, _, changed2) = fetch_and_update(None, &spec, now).unwrap();
        assert!(feed2.alerts.is_empty());
        assert_eq!(feed2.failed.len(), 1);
        assert!(!changed2);
        assert_eq!(handle.join().unwrap(), vec!["/feed.xml".to_string(), "/bad.xml".to_string()]);
    }
}
