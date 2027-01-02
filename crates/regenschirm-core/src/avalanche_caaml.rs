//! Shared EAWS CAAML v6 JSON parser for the Alpine avalanche warning services.
//!
//! One feed format (`{ "bulletins": [...] }`) covers SLF, LfU Bayern,
//! lawinen.report (AT-07 / IT-32) and the Austrian AT-02..AT-08 services.
//! Parsed feeds are stripped down to the fields needed for region lookup and
//! cached per service and language so several places share one download.

use crate::api::{ApiResult, get_bytes_url_optional};
use crate::avalanche::{
    AvalancheProblem, AvalancheReport, AvalancheSection, AvalancheSource, DetailedAvalancheReport,
    ca_aspects, de_opt_level, fmt_height, strip_html,
};
use crate::cache::Cache;
use crate::i18n::{Lang, lang};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub(crate) const CAAML_MAX_BYTES: usize = 6 * 1024 * 1024;
const SHORT_FEED_TTL_SECS: i64 = 15 * 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CaamlFeed {
    bulletins: Vec<CaamlBulletin>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaamlBulletin {
    #[serde(default)]
    start_time: Option<DateTime<Utc>>,
    #[serde(default)]
    end_time: Option<DateTime<Utc>>,
    #[serde(default)]
    regions: Vec<CaamlRegion>,
    #[serde(default)]
    level: Option<u8>,
    #[serde(default)]
    elevations: Vec<(String, u8)>,
    #[serde(default)]
    problems: Vec<AvalancheProblem>,
    #[serde(default)]
    summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaamlRegion {
    id: String,
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawDocument {
    #[serde(default)]
    bulletins: Vec<RawBulletin>,
}

#[derive(Debug, Default, Deserialize)]
struct RawBulletin {
    #[serde(default, rename = "validTime")]
    valid_time: Option<RawValidTime>,
    #[serde(default)]
    regions: Vec<RawRegion>,
    #[serde(default, rename = "dangerRatings")]
    danger_ratings: Vec<RawDangerRating>,
    #[serde(default, rename = "avalancheProblems")]
    avalanche_problems: Vec<RawProblem>,
    #[serde(default)]
    highlights: Option<String>,
    #[serde(default, rename = "avalancheActivity")]
    avalanche_activity: Option<RawActivity>,
    #[serde(default, rename = "snowpackStructure")]
    snowpack_structure: Option<RawComment>,
    #[serde(default)]
    tendency: Vec<RawTendency>,
}

#[derive(Debug, Default, Deserialize)]
struct RawValidTime {
    #[serde(default, rename = "startTime")]
    start_time: Option<String>,
    #[serde(default, rename = "endTime")]
    end_time: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRegion {
    #[serde(default, rename = "regionID")]
    region_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawDangerRating {
    #[serde(default, rename = "mainValue")]
    main_value: Option<String>,
    #[serde(default)]
    elevation: Option<RawElevation>,
    #[serde(default, rename = "validTimePeriod")]
    valid_time_period: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawElevation {
    #[serde(default, rename = "lowerBound")]
    lower_bound: Option<String>,
    #[serde(default, rename = "upperBound")]
    upper_bound: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawProblem {
    #[serde(default, rename = "problemType")]
    problem_type: Option<String>,
    #[serde(default)]
    elevation: Option<RawElevation>,
    #[serde(default)]
    aspects: Vec<String>,
    #[serde(default, rename = "avalancheSize", deserialize_with = "de_opt_level")]
    avalanche_size: Option<u8>,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default, rename = "customData")]
    custom_data: Option<RawProblemCustomData>,
}

#[derive(Debug, Default, Deserialize)]
struct RawProblemCustomData {
    #[serde(default, rename = "CH")]
    ch: Option<RawChCustomData>,
}

#[derive(Debug, Default, Deserialize)]
struct RawChCustomData {
    #[serde(default, rename = "coreZoneText")]
    core_zone_text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawActivity {
    #[serde(default)]
    highlights: Option<String>,
    #[serde(default)]
    comment: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawComment {
    #[serde(default)]
    comment: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawTendency {
    #[serde(default)]
    highlights: Option<String>,
    #[serde(default)]
    comment: Option<String>,
}

fn plain(raw: Option<&str>) -> String {
    raw.map(strip_html).unwrap_or_default().trim().to_string()
}

fn danger_level(value: Option<&str>) -> Option<u8> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "low" => Some(1),
        "moderate" => Some(2),
        "considerable" => Some(3),
        "high" => Some(4),
        "very_high" | "extreme" => Some(5),
        _ => None,
    }
}

fn bound_text(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn is_treeline(value: &str) -> bool {
    value.eq_ignore_ascii_case("treeline")
}

fn parse_number(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn bound_display(value: &str) -> String {
    if is_treeline(value) {
        "treeline".to_string()
    } else if let Some(number) = parse_number(value) {
        format!("{} m", fmt_height(number))
    } else {
        value.trim().to_string()
    }
}

fn elevation_label(elevation: Option<&RawElevation>) -> String {
    let Some(elevation) = elevation else {
        return String::new();
    };
    let lower = bound_text(elevation.lower_bound.as_deref());
    let upper = bound_text(elevation.upper_bound.as_deref());
    match (lower.as_deref(), upper.as_deref()) {
        (Some(lo), None) if is_treeline(lo) => "Above treeline".to_string(),
        (None, Some(hi)) if is_treeline(hi) => "Below treeline".to_string(),
        (Some(lo), None) => match parse_number(lo) {
            Some(number) => format!("> {} m", fmt_height(number)),
            None => format!("> {lo}"),
        },
        (None, Some(hi)) => match parse_number(hi) {
            Some(number) => format!("< {} m", fmt_height(number)),
            None => format!("< {hi}"),
        },
        (Some(lo), Some(hi)) => match (parse_number(lo), parse_number(hi)) {
            (Some(a), Some(b)) => {
                let (low, high) = if a <= b { (a, b) } else { (b, a) };
                format!("{}–{} m", fmt_height(low), fmt_height(high))
            }
            _ => format!("{}–{}", bound_display(lo), bound_display(hi)),
        },
        (None, None) => String::new(),
    }
}

fn rating_label(rating: &RawDangerRating) -> String {
    let base = elevation_label(rating.elevation.as_ref());
    match rating
        .valid_time_period
        .as_deref()
        .map(|p| p.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("earlier") => {
            if base.is_empty() {
                "Morning".to_string()
            } else {
                format!("{base} (earlier)")
            }
        }
        Some("later") => {
            if base.is_empty() {
                "Afternoon".to_string()
            } else {
                format!("{base} (later)")
            }
        }
        _ => base,
    }
}

fn caaml_elevations(ratings: &[RawDangerRating]) -> Vec<(String, u8)> {
    let mut out = Vec::new();
    for rating in ratings {
        let Some(level) = danger_level(rating.main_value.as_deref()) else {
            continue;
        };
        let label = rating_label(rating);
        if label.is_empty() {
            continue;
        }
        let row = (label, level);
        if !out.contains(&row) {
            out.push(row);
        }
    }
    out
}

fn problem_comment(problem: &RawProblem) -> String {
    let primary = plain(problem.comment.as_deref());
    if !primary.is_empty() {
        return primary;
    }
    let fallback = problem
        .custom_data
        .as_ref()
        .and_then(|data| data.ch.as_ref())
        .and_then(|ch| ch.core_zone_text.as_deref());
    plain(fallback)
}

fn caaml_problem(problem: &RawProblem) -> Option<AvalancheProblem> {
    let name = problem.problem_type.as_deref()?.trim();
    if name.is_empty() {
        return None;
    }
    let elevation = elevation_label(problem.elevation.as_ref());
    let elevations = if elevation.is_empty() {
        Vec::new()
    } else {
        vec![elevation]
    };
    let size = problem
        .avalanche_size
        .filter(|n| (1..=5).contains(n))
        .map(|n| format!("D{n}"))
        .unwrap_or_default();
    Some(AvalancheProblem {
        name: name.to_string(),
        comment: problem_comment(problem),
        elevations,
        aspects: ca_aspects(&problem.aspects),
        likelihood: String::new(),
        size,
    })
}

fn push_block(blocks: &mut Vec<String>, text: String) {
    if !text.is_empty() && !blocks.contains(&text) {
        blocks.push(text);
    }
}

fn caaml_summary(bulletin: &RawBulletin) -> String {
    let mut blocks = Vec::new();
    let top_highlight = plain(bulletin.highlights.as_deref());
    let activity = bulletin.avalanche_activity.as_ref();
    let activity_highlight = plain(activity.and_then(|a| a.highlights.as_deref()));
    let activity_comment = plain(activity.and_then(|a| a.comment.as_deref()));
    let activity_empty = activity_highlight.is_empty() && activity_comment.is_empty();
    if !top_highlight.is_empty() {
        push_block(&mut blocks, top_highlight);
    } else if !activity_highlight.is_empty() {
        push_block(&mut blocks, activity_highlight);
    }
    if !activity_comment.is_empty() {
        push_block(&mut blocks, activity_comment);
    }
    if activity_empty {
        let snowpack = plain(
            bulletin
                .snowpack_structure
                .as_ref()
                .and_then(|s| s.comment.as_deref()),
        );
        push_block(&mut blocks, snowpack);
    }
    if let Some(tendency) = bulletin.tendency.iter().find_map(|t| {
        let highlights = plain(t.highlights.as_deref());
        if !highlights.is_empty() {
            return Some(highlights);
        }
        let comment = plain(t.comment.as_deref());
        (!comment.is_empty()).then_some(comment)
    }) {
        push_block(&mut blocks, tendency);
    }
    blocks.join("\n\n")
}

fn parse_end_time(value: Option<&str>) -> Option<DateTime<Utc>> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|time| time.with_timezone(&Utc))
}

pub(crate) fn parse_feed(bytes: &[u8]) -> ApiResult<CaamlFeed> {
    let document: RawDocument =
        serde_json::from_slice(bytes).map_err(|e| format!("CAAML parse failed: {e}"))?;
    let bulletins = document
        .bulletins
        .into_iter()
        .map(|raw| {
            let end_time =
                parse_end_time(raw.valid_time.as_ref().and_then(|v| v.end_time.as_deref()));
            let start_time =
                parse_end_time(raw.valid_time.as_ref().and_then(|v| v.start_time.as_deref()));
            let level = raw
                .danger_ratings
                .iter()
                .filter_map(|r| danger_level(r.main_value.as_deref()))
                .max();
            let elevations = caaml_elevations(&raw.danger_ratings);
            let problems = raw
                .avalanche_problems
                .iter()
                .filter_map(caaml_problem)
                .collect();
            let summary = caaml_summary(&raw);
            let regions = raw
                .regions
                .iter()
                .filter_map(|region| {
                    let id = region.region_id.as_deref()?.trim();
                    if id.is_empty() {
                        return None;
                    }
                    let name = region.name.as_deref().unwrap_or("").trim().to_string();
                    Some(CaamlRegion {
                        id: id.to_string(),
                        name,
                    })
                })
                .collect();
            CaamlBulletin {
                start_time,
                end_time,
                regions,
                level,
                elevations,
                problems,
                summary,
            }
        })
        .collect();
    Ok(CaamlFeed { bulletins })
}

fn bulletin_report(
    bulletin: &CaamlBulletin,
    region: &CaamlRegion,
    level: u8,
    service: u8,
) -> AvalancheReport {
    let region_name = if region.name.trim().is_empty() {
        crate::avalanche::alpine_service_name(service).to_string()
    } else {
        region.name.trim().to_string()
    };
    let bulletin_url = crate::external_advisories::avalanche_advisory(service)
        .map(|(_, url)| url.to_string())
        .unwrap_or_default();
    AvalancheReport::Detailed(DetailedAvalancheReport {
        avalanche: Some(AvalancheSection {
            region: region_name,
            level,
            summary: bulletin.summary.clone(),
            elevations: bulletin.elevations.clone(),
            problems: bulletin.problems.clone(),
            outlook: Vec::new(),
            advices: Vec::new(),
            bulletin_url,
        }),
        landslide: None,
        source: AvalancheSource::Alpine(service),
        used_kartverket: false,
    })
}

pub(crate) fn report_for_region(
    feed: &CaamlFeed,
    region_id: &str,
    service: u8,
    now: DateTime<Utc>,
) -> Option<AvalancheReport> {
    let target = region_id.trim();
    if target.is_empty() {
        return None;
    }
    let mut fallback = None;
    let mut has_active_unrated = false;
    for bulletin in &feed.bulletins {
        if bulletin
            .end_time
            .is_some_and(|end| end + Duration::hours(24) < now)
        {
            continue;
        }
        let Some(region) = bulletin
            .regions
            .iter()
            .find(|region| region.id.trim().eq_ignore_ascii_case(target))
        else {
            continue;
        };
        let active = bulletin.start_time.is_none_or(|start| start <= now)
            && bulletin.end_time.is_none_or(|end| now <= end);
        let Some(level) = bulletin.level else {
            if active {
                has_active_unrated = true;
            }
            continue;
        };
        if active {
            return Some(bulletin_report(bulletin, region, level, service));
        }
        fallback.get_or_insert((bulletin, region, level));
    }
    if has_active_unrated {
        return None;
    }
    fallback.map(|(bulletin, region, level)| bulletin_report(bulletin, region, level, service))
}

fn language_code(service: u8, lang: Lang) -> Option<&'static str> {
    match service {
        0 => Some(match lang {
            Lang::De => "de",
            Lang::Fr => "fr",
            _ => "en",
        }),
        2 | 8 => Some(match lang {
            Lang::De => "de",
            Lang::Fr => "fr",
            Lang::Es => "es",
            _ => "en",
        }),
        1 | 3..=7 | 9 => Some(match lang {
            Lang::De => "de",
            _ => "en",
        }),
        _ => None,
    }
}

fn caaml_url(service: u8, code: &str) -> Option<String> {
    Some(match service {
        0 => format!("https://aws.slf.ch/api/bulletin/caaml/{code}/json"),
        1 => format!(
            "https://static.de-by.lawinen-warnung.eu/bulletins/latest/DE-BY_{code}_CAAMLv6.json"
        ),
        2 | 8 => {
            format!("https://static.avalanche.report/bulletins/latest/EUREGIO_{code}_CAAMLv6.json")
        }
        3 => format!("https://static.avalanche.report/bulletins/latest/AT-02_{code}_CAAMLv6.json"),
        4 => format!(
            "https://static.at-03.lawinen-warnung.eu/bulletins/latest/AT-03_{code}_CAAMLv6.json"
        ),
        5 => format!(
            "https://static.at-04.lawinen-warnung.eu/bulletins/latest/AT-04_{code}_CAAMLv6.json"
        ),
        6 => format!(
            "https://static.at-05.lawinen-warnung.eu/bulletins/latest/AT-05_{code}_CAAMLv6.json"
        ),
        7 => format!(
            "https://static.at-06.lawinen-warnung.eu/bulletins/latest/AT-06_{code}_CAAMLv6.json"
        ),
        9 => format!(
            "https://static.at-08.lawinen-warnung.eu/bulletins/latest/AT-08_{code}_CAAMLv6.json"
        ),
        _ => return None,
    })
}

fn load_cached_feed(cache: &Cache, key: &str, now: DateTime<Utc>) -> Option<CaamlFeed> {
    let (feed, saved_at) =
        cache.load_named::<CaamlFeed>(key, crate::ttl::AVALANCHE_TTL_SECS as i64)?;
    let saved: DateTime<Utc> = saved_at.into();
    if feed.bulletins.is_empty() {
        if (now - saved).num_seconds() > SHORT_FEED_TTL_SECS {
            return None;
        }
    } else {
        let max_end = feed.bulletins.iter().filter_map(|b| b.end_time).max();
        if max_end.is_some_and(|end| {
            end < now && (saved <= end || (now - saved).num_seconds() > SHORT_FEED_TTL_SECS)
        }) {
            return None;
        }
    }
    Some(feed)
}

pub(crate) fn fetch_feed(
    cache: &Cache,
    service: u8,
    now: DateTime<Utc>,
) -> ApiResult<CaamlFeed> {
    let Some(code) = language_code(service, lang()) else {
        return Ok(CaamlFeed::default());
    };
    let key = if matches!(service, 2 | 8) {
        format!("caaml_euregio_{code}")
    } else {
        format!("caaml_{service}_{code}")
    };
    if let Some(feed) = load_cached_feed(cache, &key, now) {
        return Ok(feed);
    }
    let Some(url) = caaml_url(service, code) else {
        return Ok(CaamlFeed::default());
    };
    let Some(bytes) = get_bytes_url_optional(&url, &[], CAAML_MAX_BYTES as u64)? else {
        let feed = CaamlFeed::default();
        cache.save_named(&key, &feed);
        return Ok(feed);
    };
    let feed = parse_feed(&bytes)?;
    cache.save_named(&key, &feed);
    Ok(feed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::with_lang;
    use chrono::TimeZone;

    fn winter() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 2, 12, 0, 0).single().unwrap()
    }

    fn parse(bytes: &[u8], region: &str, service: u8) -> Option<AvalancheReport> {
        let feed = parse_feed(bytes).unwrap();
        report_for_region(&feed, region, service, winter())
    }

    #[test]
    fn parses_de_by_fixture() {
        let bytes = include_bytes!("../tests/fixtures/caaml_de_by.json");
        let report = parse(bytes, "DE-BY-30", 1).expect("DE-BY report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        assert_eq!(d.source, AvalancheSource::Alpine(1));
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.region, "Werdenfelser Alpen");
        assert_eq!(av.level, 3);
        assert_eq!(
            av.elevations,
            vec![("< 1500 m".to_string(), 2), ("> 1500 m".to_string(), 3),]
        );
        assert_eq!(av.problems.len(), 2);
        assert_eq!(av.problems[0].name, "wind_slab");
        assert_eq!(av.problems[0].elevations, vec!["> 1500 m".to_string()]);
        assert_eq!(av.problems[0].aspects, "N, SE, NE, NW, E");
        assert_eq!(av.problems[1].name, "persistent_weak_layers");
        assert_eq!(av.problems[1].elevations, vec!["> 1800 m".to_string()]);
        assert!(av.summary.contains("Triebschnee"));
        assert!(av.summary.contains("\n\n"));
        assert_eq!(av.bulletin_url, crate::external_advisories::LFU_BAVARIA_URL);
    }

    #[test]
    fn parses_slf_fixture_with_snowpack_and_tendency() {
        let bytes = include_bytes!("../tests/fixtures/caaml_slf.json");
        let report = parse(bytes, "ch-4222 ", 0).expect("SLF report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        assert_eq!(d.source, AvalancheSource::Alpine(0));
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.region, "Zermatt");
        assert_eq!(av.level, 3);
        assert!(av.elevations.is_empty());
        assert_eq!(av.problems.len(), 2);
        assert_eq!(av.problems[0].name, "persistent_weak_layers");
        assert_eq!(av.problems[1].name, "new_snow");
        assert_eq!(av.problems[1].elevations, vec!["> 2200 m".to_string()]);
        assert_eq!(av.problems[1].aspects, crate::avalanche::ALL_ASPECTS);
        assert!(av.problems[0].comment.contains("Neuschnee"));
        assert!(!av.summary.is_empty());
        assert!(av.summary.contains("Schneedecke"));
        assert!(av.summary.contains("Weiterhin kritische"));
        assert!(av.summary.contains("\n\n"));
    }

    #[test]
    fn parses_at_08_treeline_and_period_fixture() {
        let bytes = include_bytes!("../tests/fixtures/caaml_at_08.json");
        let report = parse(bytes, "AT-08-03-02", 9).expect("AT-08 report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        assert_eq!(d.source, AvalancheSource::Alpine(9));
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.level, 3);
        assert_eq!(
            av.elevations,
            vec![
                ("Below treeline".to_string(), 2),
                ("Above treeline".to_string(), 3),
                ("Above treeline (earlier)".to_string(), 2),
                ("Morning".to_string(), 1),
                ("Afternoon".to_string(), 2),
            ]
        );
        assert_eq!(
            av.problems[0].elevations,
            vec!["Above treeline".to_string()]
        );
        assert_eq!(av.problems[0].aspects, crate::avalanche::ALL_ASPECTS);
    }

    #[test]
    fn parses_euregio_and_at_02_highlights() {
        let euregio = include_bytes!("../tests/fixtures/caaml_euregio.json");
        let report = parse(euregio, "AT-07-14-04", 8).expect("EUREGIO report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.level, 3);
        assert_eq!(av.problems[0].name, "persistent_weak_layers");
        assert_eq!(av.problems[0].size, "D3");

        let at02 = include_bytes!("../tests/fixtures/caaml_at_02.json");
        let report = parse(at02, "AT-02-03-01-02", 3).expect("AT-02 report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.level, 3);
        assert!(av.summary.starts_with("Spontane Lawinen"));
        assert!(
            av.summary
                .contains("Mit Neuschnee und Sturm sind spontane Lawinen möglich.")
        );
    }

    #[test]
    fn rejects_expired_no_rating_and_unknown_region() {
        let bytes = include_bytes!("../tests/fixtures/caaml_de_by.json");
        let feed = parse_feed(bytes).unwrap();
        let stale = Utc.with_ymd_and_hms(2027, 1, 4, 12, 0, 0).single().unwrap();
        assert!(report_for_region(&feed, "DE-BY-30", 1, stale).is_none());
        let edge = Utc.with_ymd_and_hms(2027, 1, 3, 16, 0, 0).single().unwrap();
        assert!(report_for_region(&feed, "DE-BY-30", 1, edge).is_some());

        let no_rating = br#"{"bulletins":[{"validTime":{"endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"X-1","name":"Test"}],"dangerRatings":[{"mainValue":"no_rating"},{"mainValue":"no_snow"}]}]}"#;
        assert!(parse(no_rating, "X-1", 1).is_none());
        let unknown = br#"{"bulletins":[{"regions":[{"regionID":"OTHER","name":"Test"}],"dangerRatings":[{"mainValue":"low"}]}]}"#;
        assert!(parse(unknown, "X-1", 1).is_none());
        // Unknown region ids return no report, malformed JSON is an error.
        assert!(parse_feed(b"not json").is_err());
    }

    #[test]
    fn falls_back_to_uppercase_ch_core_zone_text() {
        let bytes = br#"{"bulletins":[{"validTime":{"startTime":"2027-01-02T07:00:00Z","endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"CH-1","name":"Test"}],"dangerRatings":[{"mainValue":"moderate"}],"avalancheProblems":[{"problemType":"wind_slab","customData":{"CH":{"coreZoneText":"Absent comment"}}},{"problemType":"new_snow","comment":"","customData":{"CH":{"coreZoneText":"Empty comment"}}}]}]}"#;
        let report = parse(bytes, "CH-1", 0).expect("SLF report");
        let AvalancheReport::Detailed(d) = report else {
            panic!("expected detailed");
        };
        let av = d.avalanche.expect("avalanche");
        assert_eq!(av.problems[0].comment, "Absent comment");
        assert_eq!(av.problems[1].comment, "Empty comment");
    }

    #[test]
    fn skips_no_rating_and_prefers_active_bulletin() {
        let bytes = br#"{"bulletins":[
            {"validTime":{"startTime":"2027-01-02T07:00:00Z","endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"X-1","name":"One"}],"dangerRatings":[{"mainValue":"no_rating"}]},
            {"validTime":{"startTime":"2027-01-02T07:00:00Z","endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"X-1","name":"One"}],"dangerRatings":[{"mainValue":"moderate"}]},
            {"validTime":{"startTime":"2027-01-02T16:00:00Z","endTime":"2027-01-03T16:00:00Z"},"regions":[{"regionID":"X-2","name":"Two"}],"dangerRatings":[{"mainValue":"low"}]},
            {"validTime":{"startTime":"2027-01-02T07:00:00Z","endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"X-2","name":"Two"}],"dangerRatings":[{"mainValue":"considerable"}]},
            {"validTime":{"startTime":"2027-01-02T05:00:00Z","endTime":"2027-01-02T10:00:00Z"},"regions":[{"regionID":"X-3","name":"Three"}],"dangerRatings":[{"mainValue":"moderate"}]},
            {"validTime":{"startTime":"2027-01-02T11:00:00Z","endTime":"2027-01-02T16:00:00Z"},"regions":[{"regionID":"X-3","name":"Three"}],"dangerRatings":[{"mainValue":"no_rating"}]}
        ]}"#;
        let feed = parse_feed(bytes).unwrap();
        let AvalancheReport::Detailed(one) =
            report_for_region(&feed, "X-1", 1, winter()).expect("X-1 report")
        else {
            panic!("expected detailed");
        };
        assert_eq!(one.avalanche.unwrap().level, 2);
        let AvalancheReport::Detailed(two) =
            report_for_region(&feed, "X-2", 1, winter()).expect("X-2 report")
        else {
            panic!("expected detailed");
        };
        assert_eq!(two.avalanche.unwrap().level, 3);
        assert!(report_for_region(&feed, "X-3", 1, winter()).is_none());
    }

    #[test]
    fn formats_problem_and_elevation_labels_at_render_time() {
        use crate::avalanche::{format_elevation_label, format_problem_name};
        assert_eq!(format_problem_name("wind_slab"), "Wind slab");
        assert_eq!(format_problem_name("Storm Slab"), "Storm Slab");
        assert_eq!(format_problem_name("unknown_token"), "unknown_token");
        assert_eq!(
            format_problem_name("no_distinct_avalanche_problem"),
            "No distinct avalanche problem"
        );
        assert_eq!(
            format_elevation_label("treeline–2400 m"),
            "Treeline–2400 m"
        );
        assert_eq!(
            format_elevation_label("1600 m–treeline"),
            "1600 m–Treeline"
        );
        assert_eq!(format_elevation_label("Above treeline"), "Above treeline");
        assert_eq!(format_elevation_label("> 1500 m"), "> 1500 m");
        with_lang(Lang::De, || {
            assert_eq!(format_problem_name("wind_slab"), "Triebschnee");
            assert_eq!(format_problem_name("new_snow"), "Neuschnee");
            assert_eq!(
                format_problem_name("no_distinct_avalanche_problem"),
                "Kein ausgeprägtes Lawinenproblem"
            );
            assert_eq!(
                format_elevation_label("Above treeline"),
                "Über der Waldgrenze"
            );
            assert_eq!(
                format_elevation_label("Below treeline"),
                "Unter der Waldgrenze"
            );
            assert_eq!(
                format_elevation_label("treeline–2400 m"),
                "Waldgrenze–2400 m"
            );
            assert_eq!(
                format_elevation_label("1600 m–treeline"),
                "1600 m–Waldgrenze"
            );
            assert_eq!(
                format_elevation_label("Above treeline (earlier)"),
                "Über der Waldgrenze (Morgens)"
            );
            assert_eq!(
                format_elevation_label("treeline–2400 m (earlier)"),
                "Waldgrenze–2400 m (Morgens)"
            );
        });
    }

    #[test]
    fn formats_mixed_treeline_and_numeric_elevation_bounds() {
        let lower_treeline = RawElevation {
            lower_bound: Some("treeline".into()),
            upper_bound: Some("2400".into()),
        };
        assert_eq!(elevation_label(Some(&lower_treeline)), "treeline–2400 m");
        let upper_treeline = RawElevation {
            lower_bound: Some("1600".into()),
            upper_bound: Some("treeline".into()),
        };
        assert_eq!(elevation_label(Some(&upper_treeline)), "1600 m–treeline");
    }

    #[test]
    fn load_cached_feed_expires_after_bulletin_end_and_short_empty_ttl() {
        use std::time::{Duration as StdDuration, SystemTime};
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-caaml-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(dir.clone());
        let key = "caaml_test";
        let make_feed = |end_time| CaamlFeed {
            bulletins: vec![CaamlBulletin {
                start_time: None,
                end_time,
                regions: Vec::new(),
                level: Some(2),
                elevations: Vec::new(),
                problems: Vec::new(),
                summary: String::new(),
            }],
        };

        let saved_sys = SystemTime::now() - StdDuration::from_secs(600);
        let saved: DateTime<Utc> = saved_sys.into();
        let now = saved + Duration::seconds(900);
        cache.save_named_at(key, saved_sys, &make_feed(Some(saved + Duration::minutes(5))));
        assert!(load_cached_feed(&cache, key, now).is_none());
        cache.save_named_at(key, saved_sys, &make_feed(Some(now + Duration::minutes(5))));
        assert!(load_cached_feed(&cache, key, now).is_some());

        let saved_late = SystemTime::now() - StdDuration::from_secs(5 * 60);
        let saved_late_dt: DateTime<Utc> = saved_late.into();
        let end_before_saved = saved_late_dt - Duration::minutes(55);
        cache.save_named_at(key, saved_late, &make_feed(Some(end_before_saved)));
        assert!(load_cached_feed(&cache, key, saved_late_dt + Duration::minutes(5)).is_some());
        let saved_20m_late = SystemTime::now() - StdDuration::from_secs(20 * 60);
        let saved_20m_late_dt: DateTime<Utc> = saved_20m_late.into();
        let end_before_saved_late = saved_20m_late_dt - Duration::minutes(40);
        cache.save_named_at(
            key,
            saved_20m_late,
            &make_feed(Some(end_before_saved_late)),
        );
        assert!(load_cached_feed(&cache, key, saved_20m_late_dt + Duration::minutes(20)).is_none());

        let empty = CaamlFeed::default();
        let saved_20m = SystemTime::now() - StdDuration::from_secs(20 * 60);
        let saved_20m_dt: DateTime<Utc> = saved_20m.into();
        cache.save_named_at(key, saved_20m, &empty);
        assert!(load_cached_feed(&cache, key, saved_20m_dt + Duration::minutes(20)).is_none());
        let saved_5m = SystemTime::now() - StdDuration::from_secs(5 * 60);
        let saved_5m_dt: DateTime<Utc> = saved_5m.into();
        cache.save_named_at(key, saved_5m, &empty);
        assert!(load_cached_feed(&cache, key, saved_5m_dt + Duration::minutes(5)).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn feed_cache_round_trips_minimal_bulletins() {
        let feed = parse_feed(include_bytes!("../tests/fixtures/caaml_at_08.json")).unwrap();
        let json = serde_json::to_vec(&feed).unwrap();
        let decoded: CaamlFeed = serde_json::from_slice(&json).unwrap();
        assert_eq!(decoded.bulletins.len(), feed.bulletins.len());
        assert!(report_for_region(&decoded, "AT-08-03-02", 9, winter()).is_some());
    }
}
