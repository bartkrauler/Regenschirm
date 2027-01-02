//! Avalanche and landslide hazard bulletins for Canada (Avalanche Canada) and
//! Norway (NVE Varsom + NVE Landslide + Kartverket municipality lookup).
//! Alpine regions are served as link-only advisories without any network call.

use crate::api::{get_bytes_url, get_bytes_url_optional, ApiResult};
use crate::cache::{Cache, MAX_AGE_SECS};
use crate::i18n::{tr, Lang};
use chrono::{Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_BYTES: usize = 512 * 1024;
pub const ALL_ASPECTS: &str = "All aspects";
const CA_FALLBACK_URL: &str = "https://avalanche.ca";
const NO_AVALANCHE_BASE: &str =
    "https://api01.nve.no/hydrology/forecast/avalanche/v6.3.0/api/AvalancheWarningByCoordinates/Detail";
const NO_LANDSLIDE_BASE: &str =
    "https://api01.nve.no/hydrology/forecast/landslide/v1.0.10/api/Warning/Municipality";
const VARSOM_NO_AVALANCHE_REGION_BASE: &str = "https://www.varsom.no/snoskred/varsling/varsel";
const VARSOM_NO_AVALANCHE_EN: &str =
    "https://www.varsom.no/en/avalanches/avalanche-warnings/";
const VARSOM_NO_LANDSLIDE_NB: &str = "https://www.varsom.no/flom-og-jordskred/varsling";
const VARSOM_NO_LANDSLIDE_EN: &str =
    "https://www.varsom.no/en/flood-and-landslide-warning-service";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvalancheSource {
    Canada,
    Norway,
    Alpine(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvalancheProblem {
    pub name: String,
    pub comment: String,
    pub elevations: Vec<String>,
    pub aspects: String,
    pub likelihood: String,
    pub size: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvalancheDay {
    pub date: String,
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvalancheSection {
    pub region: String,
    pub level: u8,
    pub summary: String,
    pub elevations: Vec<(String, u8)>,
    pub problems: Vec<AvalancheProblem>,
    pub outlook: Vec<AvalancheDay>,
    pub advices: Vec<String>,
    pub bulletin_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandslideSection {
    pub level: u8,
    pub danger_type: String,
    pub headline: String,
    pub warning_text: String,
    pub advice_text: String,
    pub consequence_text: String,
    pub outlook: Vec<AvalancheDay>,
    pub bulletin_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailedAvalancheReport {
    pub avalanche: Option<AvalancheSection>,
    pub landslide: Option<LandslideSection>,
    pub source: AvalancheSource,
    #[serde(default)]
    pub used_kartverket: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum AvalancheReport {
    Detailed(DetailedAvalancheReport),
    LinkOnly { service_name: String, url: String },
}

impl AvalancheReport {
    pub fn is_landslide_only(&self) -> bool {
        matches!(
            self,
            Self::Detailed(d) if d.avalanche.is_none() && d.landslide.is_some()
        )
    }

    pub fn uses_avalanche_canada(&self) -> bool {
        matches!(
            self,
            Self::Detailed(d) if d.source == AvalancheSource::Canada && d.avalanche.is_some()
        )
    }

    pub fn uses_nve(&self) -> bool {
        matches!(
            self,
            Self::Detailed(d)
                if d.source == AvalancheSource::Norway
                    && (d.avalanche.is_some() || d.landslide.is_some())
        )
    }

    pub fn uses_kartverket(&self) -> bool {
        matches!(
            self,
            Self::Detailed(d)
                if d.source == AvalancheSource::Norway
                    && d.landslide.is_some()
                    && d.used_kartverket
        )
    }

    pub fn alpine_attribution(&self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Detailed(d) => match d.source {
                AvalancheSource::Alpine(service) => {
                    crate::external_advisories::alpine_attribution(service)
                }
                _ => None,
            },
            Self::LinkOnly { .. } => None,
        }
    }
}

/// Display name of an Alpine avalanche warning service.
pub fn alpine_service_name(service: u8) -> &'static str {
    match service {
        0 => "SLF / WSL",
        1 => "LfU Bayern",
        2 | 8 => "lawinen.report",
        3 => "Lawinenwarndienst Kärnten",
        4 => "Lawinenwarndienst Niederösterreich",
        5 => "Lawinenwarndienst Oberösterreich",
        6 => "Lawinenwarndienst Salzburg",
        7 => "Lawinenwarndienst Steiermark",
        9 => "Lawinenwarndienst Vorarlberg",
        _ => "Regional avalanche service",
    }
}

/// Avalanche danger labels on the five-step EAWS / North American scale.
pub fn level_label(level: u8) -> String {
    match level {
        1 => tr("Low"),
        2 => tr("Moderate"),
        3 => tr("Considerable"),
        4 => tr("High"),
        5 => tr("Extreme"),
        _ => tr("Unknown"),
    }
}

/// NVE landslide warning labels (green, yellow, orange, red).
pub fn landslide_level_label(level: u8) -> String {
    match level {
        1 => tr("Low"),
        2 => tr("Moderate"),
        3 => tr("Considerable"),
        4 => tr("High"),
        _ => tr("Unknown"),
    }
}

/// Link-only alpine / US avalanche advisory for the winter season (Nov–May).
pub fn alpine_link(lat: f64, lon: f64, now: chrono::DateTime<Utc>) -> Option<AvalancheReport> {
    let advisory = crate::external_advisories::alpine_avalanche_advisory(lat, lon, now)
        .or_else(|| crate::external_advisories::us_avalanche_advisory(lat, lon, now))?;
    Some(AvalancheReport::LinkOnly {
        service_name: advisory.provider,
        url: advisory.url.to_string(),
    })
}

/// Keep a detailed bulletin; recompute a link-only advisory live so an
/// offline Alpine tile appears immediately and never outlives the season.
pub fn effective_avalanche(
    loaded: Option<&AvalancheReport>,
    lat: Option<f64>,
    lon: Option<f64>,
    now: chrono::DateTime<Utc>,
) -> Option<AvalancheReport> {
    if let Some(report @ AvalancheReport::Detailed(_)) = loaded {
        return Some(report.clone());
    }
    alpine_link(lat?, lon?, now)
}

/// Translate the stored untranslated aspect key at render time.
pub fn format_aspects(aspects: &str) -> String {
    if aspects == ALL_ASPECTS {
        tr(ALL_ASPECTS)
    } else {
        aspects.to_string()
    }
}

/// Translate a stored EAWS avalanche problem token at render time.
pub fn format_problem_name(name: &str) -> String {
    let key = name.trim().to_ascii_lowercase();
    let msgid = match key.as_str() {
        "new_snow" => "New snow",
        "wind_slab" => "Wind slab",
        "persistent_weak_layers" => "Persistent weak layer",
        "wet_snow" => "Wet snow",
        "gliding_snow" => "Gliding snow",
        "cornices" => "Cornices",
        "favourable_situation" => "Favourable situation",
        "no_distinct_avalanche_problem" => "No distinct avalanche problem",
        _ => return name.to_string(),
    };
    tr(msgid)
}

/// Translate a stored canonical elevation or period label at render time.
pub fn format_elevation_label(label: &str) -> String {
    if let Some(base) = label.strip_suffix(" (earlier)") {
        return format!("{} ({})", format_elevation_label(base), tr("Morning"));
    }
    if let Some(base) = label.strip_suffix(" (later)") {
        return format!("{} ({})", format_elevation_label(base), tr("Afternoon"));
    }
    if let Some((lo, hi)) = label.split_once('–') {
        let lo = if lo == "treeline" { tr("Treeline") } else { lo.to_string() };
        let hi = if hi == "treeline" { tr("Treeline") } else { hi.to_string() };
        return format!("{lo}–{hi}");
    }
    match label {
        "treeline" => tr("Treeline"),
        "Above treeline" | "Below treeline" | "Morning" | "Afternoon" => tr(label),
        _ => label.to_string(),
    }
}

/// Fetch and parse the structured EAWS CAAML v6 bulletin for an Alpine place.
pub fn fetch_alpine(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<AvalancheReport>> {
    let now = Utc::now();
    if !crate::external_advisories::in_avalanche_season(now) {
        return Ok(None);
    }
    let Some(service) = crate::advisory_data::avalanche_service(lat, lon) else {
        return Ok(None);
    };
    let Some(region_id) = crate::eaws_regions::micro_region_for(service, lat, lon) else {
        return Ok(None);
    };
    let feed = crate::avalanche_caaml::fetch_feed(cache, service, now)?;
    Ok(crate::avalanche_caaml::report_for_region(
        &feed, region_id, service, now,
    ))
}

fn strip_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            let starts_tag = chars.peek().is_some_and(|next| {
                next.is_ascii_alphabetic() || *next == '/' || *next == '!'
            });
            let mut closed = false;
            for next in chars.clone() {
                if next == '<' {
                    break;
                }
                if next == '>' {
                    closed = true;
                    break;
                }
            }
            if starts_tag && closed {
                let mut tag = String::new();
                for next in chars.by_ref() {
                    if next == '>' {
                        break;
                    }
                    tag.push(next);
                }
                let lower = tag.trim().to_ascii_lowercase();
                let closing = lower.starts_with('/');
                let name = lower
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('/');
                if name == "br"
                    || (closing
                        && matches!(
                            name,
                            "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                                | "blockquote" | "ul" | "ol"
                        ))
                {
                    out.push('\n');
                }
            } else {
                out.push('<');
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn decode_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Convert HTML bulletin text to compact plain text.
pub fn strip_html(input: &str) -> String {
    let decoded = decode_entities(&strip_tags(input));
    let lines: Vec<&str> = decoded
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

fn date_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    trimmed.get(..10).unwrap_or(trimmed)
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let b = *byte;
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn fmt_height(value: f64) -> String {
    if (value.fract()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value}")
    }
}

// ---- Avalanche Canada ----

#[derive(Debug, Default, Deserialize)]
struct CaResponse {
    #[serde(default)]
    id: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    report: Option<CaReport>,
}

#[derive(Debug, Default, Deserialize)]
struct CaReport {
    #[serde(default)]
    forecaster: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    highlights: Option<String>,
    #[serde(default, rename = "dangerRatings")]
    danger_ratings: Option<Vec<CaRatingDay>>,
    #[serde(default)]
    problems: Option<Vec<CaProblem>>,
    #[serde(default, rename = "terrainAndTravelAdvice")]
    terrain_and_travel_advice: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct CaRatingDay {
    #[serde(default)]
    date: Option<CaDatedValue>,
    #[serde(default)]
    ratings: Option<CaRatings>,
}

#[derive(Debug, Default, Deserialize)]
struct CaDatedValue {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaRatings {
    #[serde(default)]
    alp: Option<CaRatingSlot>,
    #[serde(default)]
    tln: Option<CaRatingSlot>,
    #[serde(default)]
    btl: Option<CaRatingSlot>,
}

#[derive(Debug, Default, Deserialize)]
struct CaRatingSlot {
    #[serde(default)]
    display: Option<String>,
    #[serde(default)]
    rating: Option<CaRatingValue>,
}

#[derive(Debug, Default, Deserialize)]
struct CaRatingValue {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaProblem {
    #[serde(default, rename = "type")]
    kind: Option<CaDisplayValue>,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    factors: Option<Vec<CaFactor>>,
    #[serde(default)]
    data: Option<CaProblemData>,
}

#[derive(Debug, Default, Deserialize)]
struct CaDisplayValue {
    #[serde(default)]
    display: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaFactor {
    #[serde(default, rename = "type")]
    kind: Option<CaFactorType>,
    #[serde(default)]
    graphic: Option<CaGraphic>,
}

#[derive(Debug, Default, Deserialize)]
struct CaFactorType {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaGraphic {
    #[serde(default)]
    alt: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaProblemData {
    #[serde(default)]
    elevations: Option<Vec<CaProblemElevation>>,
    #[serde(default)]
    aspects: Option<Vec<CaProblemAspect>>,
}

#[derive(Debug, Default, Deserialize)]
struct CaProblemElevation {
    #[serde(default)]
    display: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaProblemAspect {
    #[serde(default)]
    value: Option<String>,
}

fn ca_level(value: &str) -> Option<u8> {
    match value.trim().to_ascii_lowercase().as_str() {
        "low" => Some(1),
        "moderate" => Some(2),
        "considerable" => Some(3),
        "high" => Some(4),
        "extreme" => Some(5),
        _ => None,
    }
}

fn ca_slot(slot: Option<&CaRatingSlot>) -> Option<(String, u8)> {
    let slot = slot?;
    let level = slot
        .rating
        .as_ref()
        .and_then(|r| r.value.as_deref())
        .and_then(ca_level)?;
    let label = slot
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Elevation")
        .to_string();
    Some((label, level))
}

fn ca_day_level(day: &CaRatingDay) -> Option<u8> {
    let ratings = day.ratings.as_ref()?;
    [&ratings.alp, &ratings.tln, &ratings.btl]
        .into_iter()
        .filter_map(|slot| ca_slot(slot.as_ref()).map(|(_, level)| level))
        .max()
}

fn ca_elevations(day: &CaRatingDay) -> Vec<(String, u8)> {
    let Some(ratings) = day.ratings.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (fallback, slot) in [
        ("Alpine", &ratings.alp),
        ("Treeline", &ratings.tln),
        ("Below Treeline", &ratings.btl),
    ] {
        if let Some((label, level)) = ca_slot(slot.as_ref()) {
            let label = if label == "Elevation" { fallback.to_string() } else { label };
            out.push((label, level));
        }
    }
    out
}

pub(crate) fn ca_aspects(values: &[String]) -> String {
    const DIRECTIONS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        let normalized = value.trim().to_ascii_uppercase();
        if !normalized.is_empty() && !seen.contains(&normalized) {
            seen.push(normalized);
        }
    }
    if !seen.is_empty() && DIRECTIONS.iter().all(|d| seen.iter().any(|s| s == d)) {
        ALL_ASPECTS.to_string()
    } else {
        seen.join(", ")
    }
}

fn factor_alt(problem: &CaProblem, kind: &str) -> String {
    problem
        .factors
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|factor| {
            factor
                .kind
                .as_ref()
                .and_then(|t| t.value.as_deref())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(kind))
        })
        .and_then(|factor| factor.graphic.as_ref())
        .and_then(|graphic| graphic.alt.as_deref())
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn ca_problem(problem: &CaProblem) -> Option<AvalancheProblem> {
    let name = problem
        .kind
        .as_ref()
        .and_then(|t| t.display.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let data = problem.data.as_ref();
    let elevations = data
        .and_then(|d| d.elevations.as_deref())
        .unwrap_or(&[])
        .iter()
        .filter_map(|e| e.display.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let aspect_values: Vec<String> = data
        .and_then(|d| d.aspects.as_deref())
        .unwrap_or(&[])
        .iter()
        .filter_map(|a| a.value.clone())
        .collect();
    Some(AvalancheProblem {
        name,
        comment: strip_html(problem.comment.as_deref().unwrap_or("")),
        elevations,
        aspects: ca_aspects(&aspect_values),
        likelihood: factor_alt(problem, "likelihood"),
        size: factor_alt(problem, "size"),
    })
}

pub fn parse_canada(bytes: &[u8]) -> ApiResult<Option<AvalancheReport>> {
    let response: CaResponse =
        serde_json::from_slice(bytes).map_err(|e| format!("Avalanche Canada parse failed: {e}"))?;
    if response.id.trim().is_empty() || response.kind.trim().is_empty() {
        return Ok(None);
    }
    let Some(report) = response.report else {
        return Ok(None);
    };
    let days = report.danger_ratings.as_deref().unwrap_or(&[]);
    let Some(today) = days.first() else {
        return Ok(None);
    };
    let Some(level) = ca_day_level(today) else {
        return Ok(None);
    };
    let url = response
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://"))
        .unwrap_or(CA_FALLBACK_URL)
        .to_string();
    let region = report
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| report.forecaster.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    let problems: Vec<AvalancheProblem> = report
        .problems
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(ca_problem)
        .collect();
    let outlook = days
        .iter()
        .skip(1)
        .filter_map(|day| {
            let level = ca_day_level(day)?;
            let date = day
                .date
                .as_ref()
                .and_then(|d| d.value.as_deref())
                .map(date_prefix)
                .filter(|d| !d.is_empty())?
                .to_string();
            Some(AvalancheDay { date, level })
        })
        .collect();
    let advices = report
        .terrain_and_travel_advice
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|text| strip_html(text))
        .filter(|text| !text.is_empty())
        .collect();
    Ok(Some(AvalancheReport::Detailed(DetailedAvalancheReport {
        avalanche: Some(AvalancheSection {
            region,
            level,
            summary: strip_html(report.highlights.as_deref().unwrap_or("")),
            elevations: ca_elevations(today),
            problems,
            outlook,
            advices,
            bulletin_url: url,
        }),
        landslide: None,
        source: AvalancheSource::Canada,
        used_kartverket: false,
    })))
}

pub fn fetch_canada(lat: f64, lon: f64) -> ApiResult<Option<AvalancheReport>> {
    let lang = if matches!(crate::i18n::lang(), Lang::Fr) { "fr" } else { "en" };
    let url = format!(
        "https://api.avalanche.ca/forecasts/{lang}/products/point?lat={lat:.4}&long={lon:.4}"
    );
    let bytes = get_bytes_url(&url, &[], MAX_BYTES as u64)?;
    parse_canada(&bytes)
}

// ---- NVE Varsom (Norway) ----

pub(crate) fn de_opt_level<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::String(s) => s.trim().parse::<u8>().ok(),
        serde_json::Value::Number(n) => n.as_u64().and_then(|v| u8::try_from(v).ok()),
        _ => None,
    })
}

#[derive(Debug, Default, Deserialize)]
struct NveAvalancheEntry {
    #[serde(rename = "RegionName", default)]
    region_name: Option<String>,
    #[serde(rename = "DangerLevel", default, deserialize_with = "de_opt_level")]
    danger_level: Option<u8>,
    #[serde(rename = "ValidFrom", default)]
    valid_from: Option<String>,
    #[serde(rename = "MainText", default)]
    main_text: Option<String>,
    #[serde(rename = "AvalancheProblems", default)]
    avalanche_problems: Option<Vec<NveProblem>>,
    #[serde(rename = "AvalancheAdvices", default)]
    avalanche_advices: Option<Vec<NveAdvice>>,
}

#[derive(Debug, Default, Deserialize)]
struct NveProblem {
    #[serde(rename = "AvalancheExtName", default)]
    ext_name: Option<String>,
    #[serde(rename = "AvalCauseName", default)]
    cause_name: Option<String>,
    #[serde(rename = "AvalProbabilityName", default)]
    probability_name: Option<String>,
    #[serde(rename = "DestructiveSizeExtName", default)]
    size_name: Option<String>,
    #[serde(rename = "AvalancheProblemTypeName", default)]
    type_name: Option<String>,
    #[serde(rename = "ValidExpositions", default)]
    valid_expositions: Option<String>,
    #[serde(rename = "ExposedHeight1", default)]
    exposed_height1: Option<f64>,
    #[serde(rename = "ExposedHeight2", default)]
    exposed_height2: Option<f64>,
    #[serde(rename = "ExposedHeightFill", default)]
    exposed_height_fill: Option<i32>,
    #[serde(
        rename = "TriggerSenitivityPropagationDestuctiveSizeText",
        default
    )]
    trigger_text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct NveAdvice {
    #[serde(rename = "Text", default)]
    text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct NveLandslideEntry {
    #[serde(rename = "ActivityLevel", default, deserialize_with = "de_opt_level")]
    activity_level: Option<u8>,
    #[serde(rename = "DangerTypeName", default)]
    danger_type_name: Option<String>,
    #[serde(rename = "ValidFrom", default)]
    valid_from: Option<String>,
    #[serde(rename = "ValidTo", default)]
    valid_to: Option<String>,
    #[serde(rename = "MainText", default)]
    main_text: Option<String>,
    #[serde(rename = "WarningText", default)]
    warning_text: Option<String>,
    #[serde(rename = "AdviceText", default)]
    advice_text: Option<String>,
    #[serde(rename = "ConsequenceText", default)]
    consequence_text: Option<String>,
}

fn opt_trim(value: Option<&str>) -> String {
    value.map(str::trim).unwrap_or("").to_string()
}

fn decode_nve_aspects(bits: Option<&str>) -> String {
    const DIRECTIONS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let Some(bits) = bits else {
        return String::new();
    };
    let chars: Vec<char> = bits.trim().chars().take(8).collect();
    if chars.len() == 8 && chars.iter().all(|c| *c == '1') {
        return ALL_ASPECTS.to_string();
    }
    chars
        .iter()
        .enumerate()
        .filter(|(_, c)| **c == '1')
        .map(|(i, _)| DIRECTIONS[i])
        .collect::<Vec<_>>()
        .join(", ")
}

fn nve_elevation(fill: Option<i32>, h1: Option<f64>, h2: Option<f64>) -> String {
    let h1 = h1.filter(|v| v.is_finite() && *v > 0.0);
    let h2 = h2.filter(|v| v.is_finite() && *v > 0.0);
    match fill {
        Some(1) => h1
            .map(|v| format!("> {} m", fmt_height(v)))
            .unwrap_or_default(),
        Some(2) => h1
            .map(|v| format!("< {} m", fmt_height(v)))
            .unwrap_or_default(),
        Some(3) => match (h1, h2) {
            (Some(a), Some(b)) => {
                let (low, high) = (a.min(b), a.max(b));
                format!("{}–{} m", fmt_height(low), fmt_height(high))
            }
            (Some(b), None) => format!("> {} m", fmt_height(b)),
            (None, Some(a)) => format!("< {} m", fmt_height(a)),
            (None, None) => String::new(),
        },
        Some(4) => match (h1, h2) {
            (Some(a), Some(b)) => {
                let (low, high) = (a.min(b), a.max(b));
                format!("< {} m / > {} m", fmt_height(low), fmt_height(high))
            }
            (Some(b), None) => format!("> {} m", fmt_height(b)),
            (None, Some(a)) => format!("< {} m", fmt_height(a)),
            (None, None) => String::new(),
        },
        _ => String::new(),
    }
}

fn nve_problem(problem: &NveProblem) -> Option<AvalancheProblem> {
    let name = opt_trim(problem.type_name.as_deref());
    let name = if name.is_empty() {
        opt_trim(problem.ext_name.as_deref())
    } else {
        name
    };
    if name.is_empty() {
        return None;
    }
    let comment = opt_trim(problem.trigger_text.as_deref());
    let comment = if comment.is_empty() {
        opt_trim(problem.cause_name.as_deref())
    } else {
        comment
    };
    let elevation = nve_elevation(
        problem.exposed_height_fill,
        problem.exposed_height1,
        problem.exposed_height2,
    );
    Some(AvalancheProblem {
        name,
        comment,
        elevations: if elevation.is_empty() { Vec::new() } else { vec![elevation] },
        aspects: decode_nve_aspects(problem.valid_expositions.as_deref()),
        likelihood: opt_trim(problem.probability_name.as_deref()),
        size: opt_trim(problem.size_name.as_deref()),
    })
}

fn nve_avalanche_bulletin_url(lang_key: u8, region: &str) -> String {
    if lang_key == 1 {
        format!(
            "{VARSOM_NO_AVALANCHE_REGION_BASE}/{}",
            percent_encode(region)
        )
    } else {
        VARSOM_NO_AVALANCHE_EN.to_string()
    }
}

fn nve_landslide_bulletin_url(lang_key: u8) -> String {
    if lang_key == 1 {
        VARSOM_NO_LANDSLIDE_NB.to_string()
    } else {
        VARSOM_NO_LANDSLIDE_EN.to_string()
    }
}

fn nve_section(
    entries: &[NveAvalancheEntry],
    today: &str,
    lang_key: u8,
) -> Option<AvalancheSection> {
    if entries.is_empty() {
        return None;
    }
    let today_idx = entries
        .iter()
        .position(|entry| {
            entry
                .valid_from
                .as_deref()
                .is_some_and(|date| date_prefix(date) == today)
        })
        .unwrap_or(0);
    let selected = &entries[today_idx];
    let level = selected.danger_level.unwrap_or(0);
    if level == 0 {
        return None;
    }
    let region = opt_trim(selected.region_name.as_deref());
    let summary = opt_trim(selected.main_text.as_deref());
    let problems = selected
        .avalanche_problems
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(nve_problem)
        .collect();
    let advices = selected
        .avalanche_advices
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|advice| opt_trim(advice.text.as_deref()))
        .filter(|text| !text.is_empty())
        .collect();
    let outlook = entries
        .iter()
        .skip(today_idx + 1)
        .filter_map(|entry| {
            let level = entry.danger_level.unwrap_or(0);
            if level == 0 {
                return None;
            }
            let date = entry.valid_from.as_deref().map(date_prefix)?;
            if date.is_empty() {
                return None;
            }
            Some(AvalancheDay {
                date: date.to_string(),
                level,
            })
        })
        .collect();
    Some(AvalancheSection {
        bulletin_url: nve_avalanche_bulletin_url(lang_key, &region),
        region,
        level,
        summary,
        elevations: Vec::new(),
        problems,
        outlook,
        advices,
    })
}

pub fn parse_nve_avalanche(
    bytes: &[u8],
    today: &str,
    lang_key: u8,
) -> ApiResult<Option<AvalancheSection>> {
    let entries: Vec<NveAvalancheEntry> = serde_json::from_slice(bytes)
        .map_err(|e| format!("NVE avalanche parse failed: {e}"))?;
    Ok(nve_section(&entries, today, lang_key))
}

fn fetch_nve_avalanche(
    lat: f64,
    lon: f64,
    lang_key: u8,
    today: &str,
    end: &str,
) -> ApiResult<Option<AvalancheSection>> {
    let url = format!(
        "{NO_AVALANCHE_BASE}/{lat:.4}/{lon:.4}/{lang_key}/{today}/{end}"
    );
    let bytes = get_bytes_url(&url, &[], MAX_BYTES as u64)?;
    parse_nve_avalanche(&bytes, today, lang_key)
}

pub fn parse_kartverket(bytes: &[u8]) -> ApiResult<Option<String>> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Kartverket parse failed: {e}"))?;
    let Some(nr) = value.get("kommunenummer") else {
        return Ok(None);
    };
    let nr = match nr {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    Ok((!nr.is_empty()).then_some(nr))
}

fn parse_nve_datetime(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim();
    ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"]
        .into_iter()
        .find_map(|fmt| NaiveDateTime::parse_from_str(value, fmt).ok())
}

fn nve_dates_match(entry: &NveLandslideEntry, today: &str, now_local: NaiveDateTime) -> bool {
    let from = entry.valid_from.as_deref().and_then(parse_nve_datetime);
    let to = entry.valid_to.as_deref().and_then(parse_nve_datetime);
    match (from, to) {
        (Some(from), Some(to)) => from <= now_local && now_local <= to,
        _ => entry
            .valid_from
            .as_deref()
            .is_some_and(|date| date_prefix(date) == today),
    }
}

fn landslide_section(
    entries: &[NveLandslideEntry],
    today: &str,
    now_local: NaiveDateTime,
    lang_key: u8,
) -> Option<LandslideSection> {
    let active = entries
        .iter()
        .filter(|entry| entry.activity_level.unwrap_or(0) >= 2)
        .filter(|entry| nve_dates_match(entry, today, now_local))
        .max_by_key(|entry| entry.activity_level.unwrap_or(0))?;
    let level = active.activity_level.unwrap_or(0);
    if level < 2 {
        return None;
    }
    let mut outlook_days: BTreeMap<String, u8> = BTreeMap::new();
    for entry in entries {
        let day_level = entry.activity_level.unwrap_or(0);
        if day_level < 2 {
            continue;
        }
        let Some(date) = entry.valid_from.as_deref().map(date_prefix) else {
            continue;
        };
        let is_future = match entry.valid_from.as_deref().and_then(parse_nve_datetime) {
            Some(from) => from > now_local,
            None => date > today,
        };
        if date.is_empty() || !is_future {
            continue;
        }
        outlook_days
            .entry(date.to_string())
            .and_modify(|max| *max = (*max).max(day_level))
            .or_insert(day_level);
    }
    let outlook = outlook_days
        .into_iter()
        .map(|(date, level)| AvalancheDay { date, level })
        .collect();
    Some(LandslideSection {
        level,
        danger_type: opt_trim(active.danger_type_name.as_deref()),
        headline: opt_trim(active.main_text.as_deref()),
        warning_text: opt_trim(active.warning_text.as_deref()),
        advice_text: opt_trim(active.advice_text.as_deref()),
        consequence_text: opt_trim(active.consequence_text.as_deref()),
        outlook,
        bulletin_url: nve_landslide_bulletin_url(lang_key),
    })
}

pub fn parse_nve_landslide(
    bytes: &[u8],
    today: &str,
    now_local: NaiveDateTime,
    lang_key: u8,
) -> ApiResult<Option<LandslideSection>> {
    let entries: Vec<NveLandslideEntry> = serde_json::from_slice(bytes)
        .map_err(|e| format!("NVE landslide parse failed: {e}"))?;
    Ok(landslide_section(&entries, today, now_local, lang_key))
}

fn fetch_nve_landslide(
    cache: &Cache,
    lat: f64,
    lon: f64,
    lang_key: u8,
    today: &str,
    now_local: NaiveDateTime,
    end: &str,
) -> ApiResult<(Option<LandslideSection>, bool)> {
    let cached = cache
        .load::<String>("kartverket_kommune", lat, lon, MAX_AGE_SECS)
        .map(|(value, _)| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let (kommune_nr, used_kartverket) = match cached {
        Some(nr) => (nr, true),
        None => {
            let url = format!(
                "https://api.kartverket.no/kommuneinfo/v1/punkt?nord={lat:.4}&ost={lon:.4}&koordsys=4258"
            );
            let Some(bytes) = get_bytes_url_optional(&url, &[], 256 * 1024)? else {
                return Ok((None, false));
            };
            let Some(nr) = parse_kartverket(&bytes)? else {
                return Ok((None, false));
            };
            cache.save("kartverket_kommune", lat, lon, &nr);
            (nr, true)
        }
    };
    let url = format!(
        "{NO_LANDSLIDE_BASE}/{kommune_nr}/{lang_key}/{today}/{end}"
    );
    let bytes = get_bytes_url(&url, &[], MAX_BYTES as u64)?;
    Ok((parse_nve_landslide(&bytes, today, now_local, lang_key)?, used_kartverket))
}

fn combine_norway(
    avalanche: ApiResult<Option<AvalancheSection>>,
    landslide: ApiResult<(Option<LandslideSection>, bool)>,
) -> ApiResult<Option<AvalancheReport>> {
    match (avalanche, landslide) {
        (Ok(None), Ok((None, _))) => Ok(None),
        (Ok(Some(avalanche)), Ok((landslide, used))) => {
            let used_kartverket = landslide.is_some() && used;
            Ok(Some(AvalancheReport::Detailed(DetailedAvalancheReport {
                avalanche: Some(avalanche),
                landslide,
                source: AvalancheSource::Norway,
                used_kartverket,
            })))
        }
        (Ok(None), Ok((Some(landslide), used))) => {
            Ok(Some(AvalancheReport::Detailed(DetailedAvalancheReport {
                avalanche: None,
                landslide: Some(landslide),
                source: AvalancheSource::Norway,
                used_kartverket: used,
            })))
        }
        (Ok(Some(avalanche)), Err(_)) => {
            Ok(Some(AvalancheReport::Detailed(DetailedAvalancheReport {
                avalanche: Some(avalanche),
                landslide: None,
                source: AvalancheSource::Norway,
                used_kartverket: false,
            })))
        }
        (Err(_), Ok((Some(landslide), used))) => {
            Ok(Some(AvalancheReport::Detailed(DetailedAvalancheReport {
                avalanche: None,
                landslide: Some(landslide),
                source: AvalancheSource::Norway,
                used_kartverket: used,
            })))
        }
        (Ok(None), Err(e)) => Err(e),
        (Err(e), Ok((None, _))) => Err(e),
        (Err(e1), Err(e2)) => Err(format!("{e1}; {e2}")),
    }
}

pub fn fetch_norway(cache: &Cache, lat: f64, lon: f64) -> ApiResult<Option<AvalancheReport>> {
    let now = Utc::now();
    let offset = crate::provider::place_offset(lat, lon, now);
    let today_date = now.with_timezone(&offset).date_naive();
    let now_local = now.with_timezone(&offset).naive_local();
    let end = today_date + Duration::days(2);
    let today = today_date.to_string();
    let end = end.to_string();
    let lang_key = if matches!(crate::i18n::lang(), Lang::Nb) { 1 } else { 2 };
    let (avalanche, landslide) = std::thread::scope(|scope| {
        let avalanche_task = scope.spawn(|| {
            fetch_nve_avalanche(lat, lon, lang_key, &today, &end)
        });
        let landslide_task = scope.spawn(|| {
            fetch_nve_landslide(cache, lat, lon, lang_key, &today, now_local, &end)
        });
        (
            avalanche_task
                .join()
                .unwrap_or_else(|_| Err("NVE avalanche worker failed".into())),
            landslide_task
                .join()
                .unwrap_or_else(|_| Err("NVE landslide worker failed".into())),
        )
    });
    combine_norway(avalanche, landslide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn winter() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 2, 12, 0, 0).single().unwrap()
    }

    fn local_dt(value: &str) -> NaiveDateTime {
        parse_nve_datetime(value).expect("test datetime")
    }

    #[test]
    fn parses_canada_fixture() {
        let bytes = include_bytes!("../tests/fixtures/avalanche_canada.json");
        let report = parse_canada(bytes).unwrap().expect("report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed report");
        };
        assert_eq!(d.source, AvalancheSource::Canada);
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.region, "Sea-to-Sky");
        assert_eq!(av.level, 3);
        assert_eq!(
            av.summary,
            "Assess how the recent snow is bonding.\nWatch for signs of instability."
        );
        assert_eq!(
            av.elevations,
            vec![
                ("Alpine".to_string(), 3),
                ("Treeline".to_string(), 2),
                ("Below Treeline".to_string(), 1),
            ]
        );
        assert_eq!(av.outlook, vec![AvalancheDay { date: "2027-01-03".into(), level: 2 }]);
        assert_eq!(av.advices, vec!["Make conservative terrain choices.".to_string()]);
        assert_eq!(av.bulletin_url, "https://avalanche.ca/forecasts/sample-whistler");
        assert_eq!(av.problems.len(), 1);
        let p = &av.problems[0];
        assert_eq!(p.name, "Storm Slab");
        assert_eq!(p.comment, "Strong wind has built slabs in lee areas.");
        assert_eq!(p.elevations, vec!["Treeline".to_string(), "Alpine".to_string()]);
        assert_eq!(p.aspects, "N, NE");
        assert_eq!(p.likelihood, "Possible");
        assert_eq!(p.size, "Small - Large");
    }

    #[test]
    fn canada_negative_and_non_numeric_ratings_return_none() {
        let empty = r#"{"id":"","url":"","type":"","report":null}"#;
        assert!(parse_canada(empty.as_bytes()).unwrap().is_none());
        let early = r#"{"id":"qc","url":"https://avalanche.ca/x","type":"avalancheforecast","report":{"dangerRatings":[{"date":{"value":"2027-01-02T00:00:00Z"},"ratings":{"alp":{"display":"Alpine","rating":{"value":"earlyseason"}},"tln":{"display":"Treeline","rating":{"value":"norating"}},"btl":{"display":"Below Treeline","rating":{"value":"offseason"}}}}]}}"#;
        assert!(parse_canada(early.as_bytes()).unwrap().is_none());
    }

    #[test]
    fn canada_url_and_aspects_fallbacks() {
        let body = r#"{"id":"x","url":"Parks Canada","type":"avalancheforecast","report":{"title":"Rockies","highlights":"<p>One &amp; two&nbsp;three<br/>four</p>","dangerRatings":[{"date":{"value":"2027-01-02T00:00:00Z"},"ratings":{"alp":{"rating":{"value":"Low"}}}}],"problems":[{"type":{"display":"Wind Slab"},"comment":"<strong>Wind</strong> &#39;loading&#39;","data":{"aspects":[{"value":"n"},{"value":"ne"},{"value":"e"},{"value":"se"},{"value":"s"},{"value":"sw"},{"value":"w"},{"value":"nw"}]}}]}}"#;
        let report = parse_canada(body.as_bytes()).unwrap().unwrap();
        let AvalancheReport::Detailed(d) = report else { panic!() };
        let av = d.avalanche.unwrap();
        assert_eq!(av.bulletin_url, CA_FALLBACK_URL);
        assert_eq!(av.summary, "One & two three\nfour");
        assert_eq!(av.problems[0].aspects, ALL_ASPECTS);
        assert_eq!(av.problems[0].comment, "Wind 'loading'");
    }

    #[test]
    fn parses_nve_avalanche_fixture() {
        let bytes = include_bytes!("../tests/fixtures/nve_avalanche.json");
        let section = parse_nve_avalanche(bytes, "2027-01-02", 1)
            .unwrap()
            .expect("section");
        assert_eq!(section.region, "Tromsø");
        assert_eq!(section.level, 2);
        assert_eq!(section.summary, "Persistent weak layers are present in the snowpack.");
        assert_eq!(
            section.bulletin_url,
            "https://www.varsom.no/snoskred/varsling/varsel/Troms%C3%B8"
        );
        assert_eq!(section.outlook, vec![AvalancheDay { date: "2027-01-03".into(), level: 2 }]);
        assert_eq!(section.advices, vec!["Avoid terrain steeper than 30 degrees.".to_string()]);
        assert_eq!(section.problems.len(), 1);
        let p = &section.problems[0];
        assert_eq!(p.name, "Persistent weak layer (slab avalanches)");
        assert_eq!(p.aspects, ALL_ASPECTS);
        assert_eq!(p.elevations, vec!["> 400 m".to_string()]);
        assert_eq!(p.likelihood, "Possible");
        assert_eq!(p.size, "2 - Medium");
        assert_eq!(p.comment, "You can trigger avalanches on many steep slopes.");

        let en = parse_nve_avalanche(bytes, "2027-01-02", 2).unwrap().unwrap();
        assert_eq!(
            en.bulletin_url,
            "https://www.varsom.no/en/avalanches/avalanche-warnings/"
        );
        let none = parse_nve_avalanche(
            br#"[{"DangerLevel":"0","DangerLevelName":null,"MainText":"No Rating","AvalancheProblems":null}]"#,
            "2027-01-02",
            2,
        )
        .unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn nve_problem_decodes_aspects_and_elevation_fill() {
        assert_eq!(
            decode_nve_aspects(Some("10100000")),
            "N, E"
        );
        assert_eq!(decode_nve_aspects(None), "");
        assert_eq!(nve_elevation(Some(1), Some(400.0), Some(400.0)), "> 400 m");
        assert_eq!(nve_elevation(Some(2), Some(600.0), None), "< 600 m");
        assert_eq!(nve_elevation(Some(3), Some(800.0), Some(400.0)), "400–800 m");
        assert_eq!(nve_elevation(Some(3), Some(400.0), Some(800.0)), "400–800 m");
        assert_eq!(nve_elevation(Some(4), Some(200.0), Some(800.0)), "< 200 m / > 800 m");
        assert_eq!(nve_elevation(Some(4), Some(800.0), Some(200.0)), "< 200 m / > 800 m");
        assert_eq!(nve_elevation(Some(1), Some(0.0), None), "");
    }

    #[test]
    fn parses_nve_landslide_fixture_and_hides_green_level() {
        let bytes = include_bytes!("../tests/fixtures/nve_landslide.json");
        let section = parse_nve_landslide(bytes, "2026-10-20", local_dt("2026-10-20T12:00:00"), 1)
            .unwrap()
            .expect("section");
        assert_eq!(section.level, 2);
        assert_eq!(section.danger_type, "Debris avalanches and debris flows");
        assert_eq!(
            section.headline,
            "Debris avalanches and debris flows warning yellow level for Nordland"
        );
        assert_eq!(section.warning_text, "Heavy rain and snowmelt may trigger debris flows.");
        assert_eq!(section.advice_text, "Keep away from steep slopes and swollen streams.");
        assert_eq!(section.consequence_text, "Exposed roads and railways may be closed.");
        assert!(section.outlook.is_empty());
        assert_eq!(section.bulletin_url, VARSOM_NO_LANDSLIDE_NB);
        // Green level alone is hidden.
        let green_only = br#"[{"ActivityLevel":"1","ValidFrom":"2026-10-21T07:00:00","ValidTo":"2026-10-22T06:59:00","MainText":"Green level"}]"#;
        assert!(parse_nve_landslide(green_only, "2026-10-21", local_dt("2026-10-21T12:00:00"), 2).unwrap().is_none());
    }

    #[test]
    fn nve_landslide_matches_valid_datetime_window() {
        let bytes = include_bytes!("../tests/fixtures/nve_landslide.json");
        let active = parse_nve_landslide(bytes, "2026-10-21", local_dt("2026-10-21T05:00:00"), 2)
            .unwrap()
            .expect("warning still active before 06:59");
        assert_eq!(active.level, 2);
        let expired = parse_nve_landslide(bytes, "2026-10-21", local_dt("2026-10-21T12:00:00"), 2)
            .unwrap();
        assert!(expired.is_none());
    }

    #[test]
    fn nve_landslide_falls_back_to_date_when_timestamp_unparseable() {
        let body = br#"[{"ActivityLevel":"2","ValidFrom":"2026-10-20","ValidTo":"not-a-date","MainText":"a"}]"#;
        let section = parse_nve_landslide(body, "2026-10-20", local_dt("2026-10-21T12:00:00"), 2)
            .unwrap()
            .expect("date fallback");
        assert_eq!(section.level, 2);
    }

    #[test]
    fn format_aspects_translates_at_render_time() {
        use crate::i18n::with_lang;
        assert_eq!(format_aspects("N, NE"), "N, NE");
        assert_eq!(format_aspects(ALL_ASPECTS), "All aspects");
        assert_eq!(
            with_lang(Lang::De, || format_aspects(ALL_ASPECTS)),
            "Alle Expositionen"
        );
    }

    #[test]
    fn strip_html_preserves_literal_less_than_signs() {
        assert_eq!(
            strip_html("Stay on slopes < 30 degrees and avoid > 35 degree start zones."),
            "Stay on slopes < 30 degrees and avoid > 35 degree start zones."
        );
        assert_eq!(
            strip_html("<p>Stay on slopes < 30°.</p>"),
            "Stay on slopes < 30°."
        );
        assert_eq!(
            strip_html("<p>One</p><p><strong>Two</strong><br/>Three</p>"),
            "One\nTwo\nThree"
        );
    }

    #[test]
    fn landslide_outlook_includes_escalation_later_today() {
        let body = br#"[
            {"ActivityLevel":"2","ValidFrom":"2026-10-20T07:00:00","ValidTo":"2026-10-21T06:59:59","MainText":"a"},
            {"ActivityLevel":"3","ValidFrom":"2026-10-21T07:00:00","ValidTo":"2026-10-22T06:59:59","MainText":"b"}
        ]"#;
        let section = parse_nve_landslide(body, "2026-10-21", local_dt("2026-10-21T05:00:00"), 2)
            .unwrap()
            .unwrap();
        assert_eq!(section.level, 2);
        assert_eq!(section.outlook, vec![AvalancheDay { date: "2026-10-21".into(), level: 3 }]);
    }

    #[test]
    fn landslide_outlook_keeps_per_day_max() {
        let body = br#"[
            {"ActivityLevel":"2","ValidFrom":"2026-10-20T07:00:00","ValidTo":"2026-10-21T06:59:00","MainText":"a"},
            {"ActivityLevel":"1","ValidFrom":"2026-10-21T07:00:00","ValidTo":"2026-10-22T06:59:00","MainText":"b"},
            {"ActivityLevel":"3","ValidFrom":"2026-10-22T07:00:00","ValidTo":"2026-10-23T06:59:00","MainText":"c"},
            {"ActivityLevel":"2","ValidFrom":"2026-10-22T07:00:00","ValidTo":"2026-10-23T06:59:00","MainText":"d"}
        ]"#;
        let section = parse_nve_landslide(body, "2026-10-20", local_dt("2026-10-20T12:00:00"), 2)
            .unwrap()
            .unwrap();
        assert_eq!(section.outlook, vec![AvalancheDay { date: "2026-10-22".into(), level: 3 }]);
        assert_eq!(section.bulletin_url, VARSOM_NO_LANDSLIDE_EN);
    }

    #[test]
    fn norway_combine_isolates_errors() {
        let av = AvalancheSection {
            region: "Tromsø".into(),
            level: 2,
            summary: "summary".into(),
            elevations: Vec::new(),
            problems: Vec::new(),
            outlook: Vec::new(),
            advices: Vec::new(),
            bulletin_url: "https://varsom.no".into(),
        };
        let ls = LandslideSection {
            level: 3,
            danger_type: "type".into(),
            headline: "headline".into(),
            warning_text: String::new(),
            advice_text: String::new(),
            consequence_text: String::new(),
            outlook: Vec::new(),
            bulletin_url: "https://varsom.no".into(),
        };
        assert!(combine_norway(Ok(None), Ok((None, false))).unwrap().is_none());
        assert!(combine_norway(Ok(None), Ok((None, true))).unwrap().is_none());
        let both = combine_norway(Ok(Some(av.clone())), Ok((Some(ls.clone()), true))).unwrap().unwrap();
        assert!(matches!(both, AvalancheReport::Detailed(ref d) if d.avalanche.is_some() && d.landslide.is_some() && d.used_kartverket));
        let only_ls = combine_norway(Ok(None), Ok((Some(ls.clone()), true))).unwrap().unwrap();
        assert!(only_ls.is_landslide_only());
        assert!(only_ls.uses_kartverket());
        let only_av = combine_norway(Ok(Some(av.clone())), Err("ls".into())).unwrap().unwrap();
        assert!(only_av.uses_nve());
        assert!(!only_av.uses_kartverket());
        let ls_with_err = combine_norway(Err("av".into()), Ok((Some(ls), true))).unwrap().unwrap();
        assert!(ls_with_err.is_landslide_only());
        assert_eq!(combine_norway(Err("av".into()), Ok((None, false))).unwrap_err(), "av");
        assert_eq!(combine_norway(Ok(None), Err("ls".into())).unwrap_err(), "ls");
        assert_eq!(
            combine_norway(Err("one".into()), Err("two".into())).unwrap_err(),
            "one; two"
        );
    }

    #[test]
    fn effective_avalanche_keeps_detailed_and_ignores_stale_links() {
        let stale = AvalancheReport::LinkOnly {
            service_name: "SLF".into(),
            url: "https://www.slf.ch/".into(),
        };
        let summer = Utc.with_ymd_and_hms(2027, 7, 15, 12, 0, 0).single().unwrap();
        assert!(effective_avalanche(Some(&stale), Some(47.4917), Some(11.0955), summer).is_none());
        assert!(matches!(
            effective_avalanche(None, Some(47.4917), Some(11.0955), winter()),
            Some(AvalancheReport::LinkOnly { .. })
        ));
        let detailed = parse_canada(include_bytes!("../tests/fixtures/avalanche_canada.json"))
            .unwrap()
            .unwrap();
        let kept = effective_avalanche(Some(&detailed), Some(47.4917), Some(11.0955), summer)
            .expect("detailed kept");
        assert_eq!(kept, detailed);
    }

    #[test]
    fn kartverket_parse_and_alpine_link() {
        assert_eq!(
            parse_kartverket(br#"{"kommunenummer":"5501"}"#).unwrap(),
            Some("5501".into())
        );
        assert_eq!(
            parse_kartverket(br#"{"kommunenummer":5501}"#).unwrap(),
            Some("5501".into())
        );
        assert_eq!(parse_kartverket(br#"{}"#).unwrap(), None);
        let link = alpine_link(47.4917, 11.0955, winter()).expect("Garmisch link");
        let AvalancheReport::LinkOnly { service_name, url } = link else {
            panic!("expected link");
        };
        assert_eq!(service_name, "LfU Bayern");
        assert_eq!(url, crate::external_advisories::LFU_BAVARIA_URL);
        assert!(alpine_link(47.4917, 11.0955, Utc.with_ymd_and_hms(2027, 7, 15, 12, 0, 0).single().unwrap()).is_none());
    }

    #[test]
    fn us_avalanche_link_is_seasonal() {
        let (lat, lon) = (39.6403, -106.3742);
        let link = effective_avalanche(None, Some(lat), Some(lon), winter())
            .expect("Vail avalanche link");
        assert_eq!(
            link,
            AvalancheReport::LinkOnly {
                service_name: "avalanche.org".into(),
                url: crate::external_advisories::AVALANCHE_ORG_URL.into(),
            }
        );
        let summer = Utc.with_ymd_and_hms(2027, 7, 15, 12, 0, 0).single().unwrap();
        assert!(effective_avalanche(None, Some(lat), Some(lon), summer).is_none());
    }
}
