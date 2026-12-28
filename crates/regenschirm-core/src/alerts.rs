//! Pure alert filtering, severity ranking and validity labels, plus the
//! combined DWD + civil-protection alert fetch.
//!
//! DWD alerts come from Bright Sky; civil warnings (NINA/KATWARN/BIWAPP/LHP/
//! police) are merged from `nina` when the DWD place carries a Warncell. If
//! the civil endpoint fails, the DWD answer is still returned and
//! `civil_failed` is set so notification dedup keeps its seen keys.

use crate::api::{self, Alert, AlertSource, AlertsResponse, ApiResult, WarningScope};
use crate::i18n::{tr, tr_fmt};
use crate::nina;
use chrono::{DateTime, Datelike, Utc};
use std::time::SystemTime;

/// How long still-active civil-protection alerts may be carried over when only
/// that endpoint fails.
pub const CIVIL_FALLBACK_MAX_AGE_SECS: i64 = 24 * 60 * 60;

/// Record when a complete answer was fetched; when a newer answer could not
/// reach the civil-protection endpoint, carry its still-active civil alerts
/// over from the last complete response for at most 24 hours.
pub fn carry_civil_alerts(
    fresh: &mut AlertsResponse,
    previous: Option<(&AlertsResponse, i64)>,
    now: i64,
) {
    if !fresh.civil_failed {
        fresh.civil_fetched_at = Some(now);
        return;
    }
    let Some((prev, saved_at)) = previous else {
        fresh.civil_fetched_at = None;
        return;
    };
    // Older cached files have no stamp; a complete response was fetched when saved.
    let previous_at = prev
        .civil_fetched_at
        .or_else(|| (!prev.civil_failed).then_some(saved_at));
    let Some(civil_at) = previous_at
        .filter(|at| now >= *at && now - *at <= CIVIL_FALLBACK_MAX_AGE_SECS)
    else {
        fresh.civil_fetched_at = None;
        return;
    };
    let now_utc = DateTime::<Utc>::from_timestamp(now, 0).unwrap_or_else(Utc::now);
    for alert in visible_alerts(prev, now_utc) {
        if !is_civil(alert) || alert.is_cancel {
            continue;
        }
        if fresh
            .alerts
            .iter()
            .any(|a| a.id == alert.id && a.external_id == alert.external_id)
        {
            continue;
        }
        fresh.alerts.push(alert.clone());
    }
    fresh.civil_fetched_at = Some(civil_at);
}

/// Drop carried-over civil alerts from a cached partial answer once the last
/// complete civil fetch is missing or older than the fallback limit.
pub fn expire_carried_civil(resp: &mut AlertsResponse, now: i64) {
    if !resp.civil_failed {
        return;
    }
    let fresh = resp
        .civil_fetched_at
        .is_some_and(|at| now >= at && now - at <= CIVIL_FALLBACK_MAX_AGE_SECS);
    if !fresh {
        resp.alerts.retain(|alert| !is_civil(alert));
        resp.civil_fetched_at = None;
    }
}

/// Note shown with the warning section when the list could not be refreshed.
/// An incomplete civil-protection answer or a failed request yields a hint;
/// with a previous response the hint names the time that status is from.
pub fn status_note(
    resp: Option<&AlertsResponse>,
    saved_at: Option<SystemTime>,
    failed: bool,
    units: &crate::units::Units,
) -> Option<String> {
    if failed {
        // A partial answer combines the last fetch time with an older complete
        // civil-protection fetch; report the older time.
        let civil_at = resp
            .filter(|r| r.civil_failed)
            .and_then(|r| r.civil_fetched_at)
            .filter(|at| *at >= 0)
            .and_then(|at| {
                std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(at as u64))
            });
        let status_at = match (saved_at, civil_at) {
            (Some(saved), Some(civil)) => Some(saved.min(civil)),
            (saved, civil) => saved.or(civil),
        };
        return match (resp.is_some(), status_at) {
            (true, Some(saved)) => {
                let local: chrono::DateTime<chrono::Local> = saved.into();
                Some(tr_fmt(
                    "Warnings could not be updated — showing the status from {time}",
                    &[("time", &units.clock(&local.fixed_offset()))],
                ))
            }
            _ => Some(tr("Warnings could not be updated")),
        };
    }
    if resp.is_some_and(|r| r.civil_failed) {
        return Some(tr("Warnings could not be updated"));
    }
    None
}

/// Bright Sky DWD alerts plus NINA/KATWARN/BIWAPP warnings for the location's
/// Warncell. A failing civil endpoint never hides the DWD warnings.
pub fn fetch_combined(lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    let mut resp = api::brightsky_alerts(lat, lon, tz)?;
    if let Some(ars) = resp
        .location
        .as_ref()
        .and_then(|location| location.warn_cell_id)
        .and_then(nina::ars_from_warn_cell)
    {
        match nina::fetch_for_ars(&ars) {
            Ok(civil) => resp.alerts.extend(civil),
            Err(error) => {
                eprintln!("civil warnings unavailable: {error}");
                // A missing civil answer must not wipe the "already notified"
                // keys, or every warning would re-notify when it recovers.
                resp.civil_failed = true;
            }
        }
    }
    // DWD coastal and inland-lake warnings are supplementary; their failure
    // must never hide Bright Sky or NINA alerts.
    match crate::warning_map::fetch_marine_at(lat, lon, Utc::now()) {
        Ok(marine) => {
            for alert in marine {
                let duplicate = alert.external_id.as_deref().is_some_and(|id| {
                    resp.alerts
                        .iter()
                        .any(|existing| existing.external_id.as_deref() == Some(id))
                });
                if !duplicate {
                    resp.alerts.push(alert);
                }
            }
        }
        Err(error) => eprintln!("marine warnings unavailable: {error}"),
    }
    Ok(resp)
}

/// Display badge for a warning scope, or `None` for ordinary municipal
/// warnings that need no extra badge.
pub fn scope_label(scope: WarningScope) -> Option<String> {
    match scope {
        WarningScope::Commune => None,
        WarningScope::Coastal => Some(tr("Coast")),
        WarningScope::InlandLake => Some(tr("Inland lake")),
    }
}

/// Whether an alert comes from civil protection. Older/cached alerts carry no
/// explicit flag, so anything that is not DWD counts as civil.
pub fn is_civil(a: &Alert) -> bool {
    a.is_civil.unwrap_or(a.source != AlertSource::Dwd)
}

/// Display badge for one alert: provider override wins over the legacy enum.
pub fn alert_source_label(a: &Alert) -> String {
    a.alert_source_label.clone().unwrap_or_else(|| source_label(a.source))
}

/// True while at least one visible civil warning is active (not a cancellation).
pub fn has_active_civil_alert(resp: &AlertsResponse, now: DateTime<Utc>) -> bool {
    visible_alerts(resp, now)
        .iter()
        .any(|a| is_civil(a) && !a.is_cancel)
}

/// Active civil warnings first, then DWD, then cancellations; within each
/// group the higher severity wins.
pub fn sort_alerts(alerts: &mut [&Alert]) {
    fn group(a: &Alert) -> u8 {
        if a.is_cancel {
            2
        } else if is_civil(a) {
            0
        } else {
            1
        }
    }
    alerts.sort_by(|a, b| {
        group(a)
            .cmp(&group(b))
            .then_with(|| severity_rank(b.severity.as_deref()).cmp(&severity_rank(a.severity.as_deref())))
    });
}

pub fn source_label(source: AlertSource) -> String {
    match source {
        AlertSource::Dwd => "DWD".to_string(),
        AlertSource::Nina => "NINA".to_string(),
        AlertSource::Katwarn => "KATWARN".to_string(),
        AlertSource::Biowapp => "BIOWAPP".to_string(),
        AlertSource::Lhp => tr("Flood"),
        AlertSource::Police => tr("Police"),
    }
}

/// Alerts whose expiry is still in the future. Missing or malformed expiry
/// timestamps stay visible, matching the shell widget's behaviour.
pub fn visible_alerts(resp: &AlertsResponse, now: chrono::DateTime<Utc>) -> Vec<&Alert> {
    resp.alerts.iter()
        .filter(|alert| alert.expires.as_deref()
            .and_then(api::parse_ts)
            .map(|expires| expires.with_timezone(&Utc) > now)
            .unwrap_or(true))
        .collect()
}

/// One "Mi 03:00 – Mi 14:00" line for a merged warning body.
fn window_line(a: &Alert, units: &crate::units::Units) -> Option<String> {
    let fmt = |s: &str| -> Option<String> {
        api::parse_ts(s).map(|ts| format!("{} {}", crate::viewmodel::weekday_short(ts.weekday()), units.clock(&ts)))
    };
    match (fmt(&a.onset), a.expires.as_deref().and_then(fmt)) {
        (Some(start), Some(end)) => Some(format!("{start} – {end}")),
        (Some(start), None) => Some(tr_fmt("from {time}", &[("time", &start)])),
        (None, Some(end)) => Some(tr_fmt("until {time}", &[("time", &end)])),
        (None, None) => None,
    }
}

/// The phenomenon a warning is about: its headline, or the event text when a
/// provider publishes no headline.
fn phenomenon_text(a: &Alert) -> (String, String) {
    let de = a.headline_de.clone().filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| a.event_de.clone().unwrap_or_default());
    let en = a.headline_en.clone().filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| a.event_en.clone().unwrap_or_default());
    (de, en)
}

fn same_phenomenon(a: &Alert, b: &Alert) -> bool {
    a.is_cancel == b.is_cancel
        && is_civil(a) == is_civil(b)
        && a.scope == b.scope
        && alert_source_label(a) == alert_source_label(b)
        && phenomenon_text(a) == phenomenon_text(b)
        // MeteoAlarm publishes distinct warnings (e.g. coast vs. mountains)
        // under the same headline; only merge entries of the same CAP id.
        && (alert_source_label(a) != "MeteoAlarm" || a.external_id == b.external_id)
}

/// Visible alerts for display, with consecutive follow-up warnings merged.
/// DWD and FMI split one weather event into touching time windows (e.g. wind
/// gusts 03–14 h and 14–04 h, often with updated gust speeds in the text), and
/// LHP publishes several flood pre-warnings under the same headline for
/// neighbouring river catchments. Shown as separate rows they read as
/// duplicates, so alerts about the same phenomenon whose windows touch or
/// overlap become one alert: the highest severity sets the row, the areas are
/// combined, and the windows plus every distinct description are listed in
/// the body.
pub fn grouped_visible_alerts(resp: &AlertsResponse, now: DateTime<Utc>, units: &crate::units::Units) -> Vec<Alert> {
    let visible = visible_alerts(resp, now);
    let mut groups: Vec<Vec<&Alert>> = Vec::new();
    for alert in visible {
        match groups.iter_mut().find(|g| same_phenomenon(g[0], alert)) {
            Some(group) => group.push(alert),
            None => groups.push(vec![alert]),
        }
    }
    let mut out: Vec<Alert> = Vec::new();
    for mut group in groups {
        group.sort_by_key(|a| api::parse_ts(&a.onset).map(|t| t.with_timezone(&Utc)));
        let mut clusters: Vec<Vec<&Alert>> = Vec::new();
        let mut current: Vec<&Alert> = Vec::new();
        let mut max_end: Option<DateTime<Utc>> = None;
        let mut open_ended = false;
        for alert in group {
            let Some(start) = api::parse_ts(&alert.onset).map(|t| t.with_timezone(&Utc)) else {
                // Unreadable onset: never merge, show on its own.
                if !current.is_empty() {
                    clusters.push(std::mem::take(&mut current));
                    max_end = None;
                    open_ended = false;
                }
                clusters.push(vec![alert]);
                continue;
            };
            let joins = !current.is_empty() && (open_ended || max_end.is_some_and(|end| start <= end));
            if !joins && !current.is_empty() {
                clusters.push(std::mem::take(&mut current));
                max_end = None;
                open_ended = false;
            }
            match alert.expires.as_deref().and_then(api::parse_ts).map(|t| t.with_timezone(&Utc)) {
                Some(end) => max_end = Some(max_end.map_or(end, |m| m.max(end))),
                None => open_ended = true,
            }
            current.push(alert);
        }
        if !current.is_empty() {
            clusters.push(current);
        }
        for cluster in clusters {
            let first = cluster[0];
            if cluster.len() == 1 {
                out.push(first.clone());
                continue;
            }
            let mut merged = first.clone();
            if cluster.iter().all(|a| a.expires.is_some()) {
                // Span to the latest window end, keeping that window's stamp.
                let latest = cluster.iter()
                    .max_by_key(|a| a.expires.as_deref().and_then(api::parse_ts))
                    .and_then(|a| a.expires.clone());
                merged.expires = latest;
            } else {
                // An open-ended window never expires.
                merged.expires = None;
            }
            // The highest severity sets the row colour and the instruction.
            if let Some(top) = cluster.iter()
                .max_by_key(|a| severity_rank(a.severity.as_deref()))
            {
                merged.severity = top.severity.clone();
            }
            if let Some(instruction) = cluster.iter()
                .find_map(|a| a.instruction_de.clone().filter(|s| !s.trim().is_empty()))
            {
                merged.instruction_de = Some(instruction);
            }
            if let Some(instruction) = cluster.iter()
                .find_map(|a| a.instruction_en.clone().filter(|s| !s.trim().is_empty()))
            {
                merged.instruction_en = Some(instruction);
            }
            // Neighbouring river catchments etc.: union of the areas.
            let mut areas: Vec<String> = Vec::new();
            for a in &cluster {
                if let Some(area) = a.area_desc.as_deref().filter(|s| !s.trim().is_empty()) {
                    if !areas.iter().any(|existing| existing == area) {
                        areas.push(area.to_string());
                    }
                }
            }
            if !areas.is_empty() {
                merged.area_desc = Some(areas.join(" · "));
            }
            let windows: Vec<String> = cluster.iter().filter_map(|a| window_line(a, units)).collect();
            let window_block = windows.join("\n");
            let mut seen_de: Vec<String> = Vec::new();
            let mut seen_en: Vec<String> = Vec::new();
            for a in &cluster {
                let de = a.description_de.clone().unwrap_or_default();
                if !de.trim().is_empty() && !seen_de.contains(&de) {
                    seen_de.push(de);
                }
                let en = a.description_en.clone().unwrap_or_default();
                if !en.trim().is_empty() && !seen_en.contains(&en) {
                    seen_en.push(en);
                }
            }
            let combine = |descs: Vec<String>| -> Option<String> {
                let mut parts: Vec<String> = Vec::new();
                if !window_block.is_empty() {
                    parts.push(window_block.clone());
                }
                if !descs.is_empty() {
                    parts.push(descs.join("\n\n"));
                }
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            };
            if let Some(desc) = combine(seen_de) {
                merged.description_de = Some(desc);
            }
            if let Some(desc) = combine(seen_en) {
                merged.description_en = Some(desc);
            }
            out.push(merged);
        }
    }
    let mut refs: Vec<&Alert> = out.iter().collect();
    sort_alerts(&mut refs);
    refs.into_iter().cloned().collect()
}

/// Canonical weather warning element categories for per-place push filters.
/// Best-effort classification from provider-localized `event_de` / `event_en`
/// (with headline fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlertCategory {
    Wind,
    Thunderstorm,
    Rain,
    SnowIce,
    Frost,
    Heat,
    Fog,
    FloodCoastal,
    Other,
}

impl AlertCategory {
    pub const ALL: [AlertCategory; 9] = [
        Self::Wind,
        Self::Thunderstorm,
        Self::Rain,
        Self::SnowIce,
        Self::Frost,
        Self::Heat,
        Self::Fog,
        Self::FloodCoastal,
        Self::Other,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Wind => "wind",
            Self::Thunderstorm => "thunderstorm",
            Self::Rain => "rain",
            Self::SnowIce => "snow_ice",
            Self::Frost => "frost",
            Self::Heat => "heat",
            Self::Fog => "fog",
            Self::FloodCoastal => "flood_coastal",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Wind => tr("Wind"),
            Self::Thunderstorm => tr("Thunderstorm"),
            Self::Rain => tr("Rain"),
            Self::SnowIce => tr("Snow / Ice"),
            Self::Frost => tr("Frost"),
            Self::Heat => tr("Heat"),
            Self::Fog => tr("Fog"),
            Self::FloodCoastal => tr("Flood / Coastal"),
            Self::Other => tr("Other"),
        }
    }

    /// Classify an alert across providers using its event name (falling back to
    /// headline when the event is empty). Order puts thunderstorms before wind/rain.
    pub fn classify(alert: &Alert) -> Self {
        let mut raw = String::new();
        for part in [alert.event_de.as_deref(), alert.event_en.as_deref()] {
            if let Some(s) = part.map(str::trim).filter(|s| !s.is_empty()) {
                raw.push(' ');
                raw.push_str(s);
            }
        }
        if raw.is_empty() {
            for part in [alert.headline_de.as_deref(), alert.headline_en.as_deref()] {
                if let Some(s) = part.map(str::trim).filter(|s| !s.is_empty()) {
                    raw.push(' ');
                    raw.push_str(s);
                }
            }
        }
        let text = raw.to_lowercase().replace('-', " ");
        let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
        let has_word = |words: &[&str]| {
            text.split(|c: char| !c.is_alphanumeric())
                .any(|tok| words.contains(&tok))
        };

        if has(&["snow squall"]) {
            Self::SnowIce
        } else if has(&["gewitter", "thunderstorm", "tornado", "squall", "lightning", "orage", "tormenta", "åska"]) {
            Self::Thunderstorm
        } else if has(&["sturmflut", "storm surge", "hochwasser", "flood", "avalanche", "lawin", "inond", "översväm"]) {
            // Check compound flood/storm-surge terms before generic "sturm"/"storm".
            Self::FloodCoastal
        } else if has(&["schneesturm", "snowstorm", "snöstorm", "isstorm", "ice storm", "winter storm", "blizzard", "freezing rain", "freezing drizzle", "eisregen"]) {
            Self::SnowIce
        } else if has(&["rainstorm", "rain storm"]) {
            Self::Rain
        } else if has(&["sturm", "wind", "orkan", "gale", "böe", "gust", "hurricane", "typhoon", "storm", "kuling", "viento"])
            || has_word(&["vent"])
        {
            Self::Wind
        } else if has(&["coastal", "marine", "küst", "surge"]) {
            Self::FloodCoastal
        } else if has(&["schnee", "snow", "glätte", "glatteis", "sleet", "neige", "nieve", "snö", "halka"])
            || has_word(&["ice", "icy", "icing"])
        {
            Self::SnowIce
        } else if has(&["frost", "freeze", "helada", "kyla", "low temperature"])
            || has_word(&["gel", "cold"])
        {
            Self::Frost
        } else if has(&["hitze", "heat", "canicule", "calor", "värme", "high temperature"])
            || has_word(&["hot"])
        {
            Self::Heat
        } else if has(&["nebel", "fog", "brouillard", "niebla", "dimma"]) {
            Self::Fog
        } else if has(&["regen", "rain", "precipitation", "niederschlag", "tauwetter", "pluie", "lluvia", "regn", "shower"]) {
            Self::Rain
        } else {
            Self::Other
        }
    }
}

pub fn severity_rank(s: Option<&str>) -> i32 {
    match s.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "extreme" => 3,
        "severe" => 2,
        "moderate" => 1,
        "minor" => 0,
        _ => -1,
    }
}

pub fn severity_color(s: Option<&str>) -> (f64, f64, f64) {
    match s.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "extreme" => (0.878, 0.106, 0.141),   // #e01b24
        "severe" => (1.0, 0.47, 0.0),         // #ff7800
        "moderate" => (0.965, 0.827, 0.176),  // #f6d32d
        "minor" => (0.208, 0.518, 0.894),     // #3584e4
        _ => (0.5, 0.5, 0.5),
    }
}

fn alert_time_text(s: &str, units: &crate::units::Units) -> Option<String> {
    api::parse_ts(s).map(|ts| {
        format!("{} {}", crate::viewmodel::weekday_short(ts.weekday()), units.clock(&ts))
    })
}

/// `"until {time}"` / `"from {time}"` validity label for a warning window.
pub fn validity_text_at(
    onset: Option<&str>,
    expires: Option<&str>,
    units: &crate::units::Units,
    now: DateTime<Utc>,
) -> String {
    let start = onset.and_then(|s| alert_time_text(s, units));
    let end = expires.and_then(|s| alert_time_text(s, units));
    let upcoming = onset
        .and_then(api::parse_ts)
        .is_some_and(|t| t.with_timezone(&Utc) > now);
    let open_ended = tr("until further notice");
    match (upcoming, start, end) {
        (true, Some(start), Some(end)) => format!(
            "{} · {}",
            tr_fmt("from {time}", &[("time", &start)]),
            tr_fmt("until {time}", &[("time", &end)]),
        ),
        (_, _, Some(end)) => tr_fmt("until {time}", &[("time", &end)]),
        (_, Some(start), None) => format!(
            "{} · {}",
            tr_fmt("from {time}", &[("time", &start)]),
            open_ended,
        ),
        (_, None, None) => open_ended,
    }
}

/// `"until {time}"` / `"from {time}"` validity label for an alert card.
pub fn alert_validity_text(a: &Alert, units: &crate::units::Units) -> String {
    alert_validity_text_at(a, units, Utc::now())
}

pub fn alert_validity_text_at(a: &Alert, units: &crate::units::Units, now: DateTime<Utc>) -> String {
    validity_text_at(Some(&a.onset), a.expires.as_deref(), units, now)
}

/// Plain-text warning suitable for the clipboard or a share sheet.
pub fn format_share_text(a: &Alert, units: &crate::units::Units, de: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    let badge = if a.is_cancel { tr("All-clear") } else { alert_source_label(a) };
    let mut title = a.headline(de);
    if title.trim().is_empty() {
        title = a.event(de);
    }
    if title.trim().is_empty() {
        title = tr("Weather warning");
    }
    if badge.trim().is_empty() {
        lines.push(title);
    } else {
        lines.push(format!("{badge}: {title}"));
    }
    if let Some(area) = a.area_desc.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(area.to_string());
    }
    let validity = alert_validity_text(a, units);
    if !validity.is_empty() {
        lines.push(validity);
    }
    let description = a.description(de);
    if !description.trim().is_empty() {
        lines.push(String::new());
        lines.push(description.trim().to_string());
    }
    if let Some(instruction) = a.instruction(de).filter(|s| !s.trim().is_empty()) {
        lines.push(String::new());
        lines.push(instruction.trim().to_string());
    }
    if let Some(url) = a.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(String::new());
        lines.push(url.to_string());
    }
    lines.join("\n").trim().to_string()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_alerts_are_hidden() {
        let mut resp: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-23T12:00:00+01:00")
            .unwrap()
            .with_timezone(&Utc);

        assert!(visible_alerts(&resp, now).is_empty());

        let mut active = resp.alerts[0].clone();
        active.id = 2;
        active.expires = Some("2026-11-23T18:00:00+01:00".into());
        let expired = resp.alerts.remove(0);
        resp.alerts = vec![active, expired];

        let visible = visible_alerts(&resp, now);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, 2);
    }

    #[test]
    fn consecutive_warnings_of_one_phenomenon_merge_for_display() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut a = alert(1, AlertSource::Dwd, "minor", false);
        a.onset = "2026-12-16T03:00:00+01:00".into();
        a.expires = Some("2026-12-16T14:00:00+01:00".into());
        a.external_id = None;
        a.headline_de = Some("WINDBÖEN".into());
        a.headline_en = Some("WIND GUSTS".into());
        a.event_de = Some("WINDBÖEN".into());
        a.event_en = Some("WIND GUSTS".into());
        a.description_de = Some("Wind".into());
        a.description_en = Some("Wind".into());
        a.area_desc = None;
        let mut b = a.clone();
        b.id = 2;
        b.onset = "2026-12-16T14:00:00+01:00".into();
        b.expires = Some("2026-12-17T04:00:00+01:00".into());
        let resp = AlertsResponse { alerts: vec![a.clone(), b.clone()], location: None, civil_failed: false, civil_fetched_at: None };
        let now = api::parse_ts("2026-12-16T08:00:00+01:00").unwrap().with_timezone(&Utc);
        let grouped = grouped_visible_alerts(&resp, now, &units);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].onset, a.onset);
        assert_eq!(grouped[0].expires.as_deref(), b.expires.as_deref());
        let body = grouped[0].description_de.as_deref().unwrap();
        assert!(body.contains("03:00") && body.contains("14:00") && body.contains("04:00"), "{body}");
        assert_eq!(body.lines().filter(|l| l.contains(" – ")).count(), 2, "{body}");

        // A gap between the windows keeps both rows.
        let mut c = a.clone();
        c.id = 3;
        c.onset = "2026-12-16T03:00:00+01:00".into();
        c.expires = Some("2026-12-16T10:00:00+01:00".into());
        let mut d = b.clone();
        d.id = 4;
        let gapped = AlertsResponse { alerts: vec![c, d], location: None, civil_failed: false, civil_fetched_at: None };
        assert_eq!(grouped_visible_alerts(&gapped, now, &units).len(), 2);

        // Different phenomenon (headline) keeps both rows.
        let mut e = b.clone();
        e.id = 5;
        e.headline_de = Some("ANDERE".into());
        e.headline_en = Some("OTHER".into());
        let different = AlertsResponse { alerts: vec![a.clone(), e], location: None, civil_failed: false, civil_fetched_at: None };
        assert_eq!(grouped_visible_alerts(&different, now, &units).len(), 2);

        // Wernigerode pattern: touching windows, same headline but upgraded
        // gust text and higher severity in the second window.
        let mut severe = b.clone();
        severe.id = 6;
        severe.severity = Some("severe".into());
        severe.description_de = Some("Sturmböen zwischen 70 und 85 km/h".into());
        severe.description_en = Some("Gale gusts between 70 and 85 km/h".into());
        let sturm = AlertsResponse {
            alerts: vec![a.clone(), severe],
            location: None, civil_failed: false,
            civil_fetched_at: None,
        };
        let merged = grouped_visible_alerts(&sturm, now, &units);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].severity.as_deref(), Some("severe"));
        let body = merged[0].description_de.as_deref().unwrap();
        assert!(body.contains("Wind") && body.contains("70 und 85 km/h"), "{body}");

        // Hochwasser pattern: open-ended warnings under one headline for two
        // river catchments become one row listing both areas.
        let mut ilse = a.clone();
        ilse.id = 7;
        ilse.severity = None;
        ilse.onset = "2026-12-15T11:49:00+01:00".into();
        ilse.expires = None;
        ilse.headline_de = Some("Hochwasser Vorwarnung".into());
        ilse.headline_en = Some("Flood pre-warning".into());
        ilse.description_de = Some("Ilse steigt".into());
        ilse.description_en = Some("Ilse rising".into());
        ilse.area_desc = Some("Flussgebiet Ilse".into());
        let mut bode = ilse.clone();
        bode.id = 8;
        bode.onset = "2026-12-14T13:27:00+01:00".into();
        bode.description_de = Some("Bode steigt".into());
        bode.description_en = Some("Bode rising".into());
        bode.area_desc = Some("Flussgebiet Bode".into());
        let flood = AlertsResponse { alerts: vec![ilse, bode], location: None, civil_failed: false, civil_fetched_at: None };
        let merged = grouped_visible_alerts(&flood, now, &units);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].expires, None);
        assert_eq!(merged[0].onset, "2026-12-14T13:27:00+01:00");
        let area = merged[0].area_desc.as_deref().unwrap();
        assert!(area.contains("Flussgebiet Ilse") && area.contains("Flussgebiet Bode"), "{area}");
        let body = merged[0].description_de.as_deref().unwrap();
        assert!(body.contains("Ilse steigt") && body.contains("Bode steigt"), "{body}");
    }

    #[test]
    fn validity_shows_upcoming_onset_in_the_alerts_timezone() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut a = alert(1, AlertSource::Dwd, "moderate", false);
        a.onset = "2026-12-18T01:00:00+01:00".into();
        a.expires = Some("2026-12-18T23:59:00+01:00".into());
        let now = api::parse_ts("2026-12-17T20:00:00Z").unwrap().with_timezone(&Utc);
        let text = alert_validity_text_at(&a, &units, now);
        assert!(text.contains("01:00") && text.contains("23:59"), "{text}");
        assert!(!text.contains("00:00"), "onset must keep its +01:00 offset: {text}");
        // An already running warning keeps the compact "until" label.
        let active_now = api::parse_ts("2026-12-18T02:00:00+01:00").unwrap().with_timezone(&Utc);
        assert!(!alert_validity_text_at(&a, &units, active_now).contains("01:00"));
    }

    #[test]
    fn open_ended_warnings_show_until_further_notice() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut a = alert(1, AlertSource::Dwd, "moderate", false);
        a.onset = "2026-12-28T08:46:00+01:00".into();
        a.expires = None;
        let now = api::parse_ts("2026-12-28T12:00:00Z").unwrap().with_timezone(&Utc);
        let text = alert_validity_text_at(&a, &units, now);
        assert!(text.contains("08:46") && text.contains("until further notice"), "{text}");
        a.onset.clear();
        assert_eq!(alert_validity_text_at(&a, &units, now), "until further notice");
    }

    #[test]
    fn marine_scopes_have_labels_and_stay_separate_from_commune_warnings() {
        assert_eq!(scope_label(WarningScope::Commune), None);
        assert_eq!(scope_label(WarningScope::Coastal).as_deref(), Some("Coast"));
        assert_eq!(scope_label(WarningScope::InlandLake).as_deref(), Some("Inland lake"));
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let make = |id: i64, scope: WarningScope| {
            let mut a = alert(id, AlertSource::Dwd, "moderate", false);
            a.onset = "2026-12-28T08:00:00+01:00".into();
            a.expires = Some("2026-12-28T20:00:00+01:00".into());
            a.headline_de = Some("BÖEN".into());
            a.headline_en = Some("GUSTS".into());
            a.event_de = Some("BÖEN".into());
            a.event_en = Some("GUSTS".into());
            a.scope = scope;
            a
        };
        let now = api::parse_ts("2026-12-28T10:00:00Z").unwrap().with_timezone(&Utc);
        let resp = AlertsResponse {
            alerts: vec![make(1, WarningScope::Commune), make(2, WarningScope::Coastal)],
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        };
        assert_eq!(grouped_visible_alerts(&resp, now, &units).len(), 2);
    }

    #[test]
    fn share_text_contains_source_content_and_links() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut a = alert(1, AlertSource::Dwd, "moderate", false);
        a.onset = "2026-12-16T03:00:00+01:00".into();
        a.expires = Some("2026-12-16T14:00:00+01:00".into());
        a.headline_de = Some("Amtliche WARNUNG vor WINDBÖEN".into());
        a.headline_en = Some("Official WARNING of WIND GUSTS".into());
        a.description_de = Some("Es treten Sturmböen auf.".into());
        a.description_en = Some("Gale gusts are expected.".into());
        a.instruction_en = Some("Secure loose objects.".into());
        a.area_desc = Some("Berlin".into());
        a.url = Some("https://example.org/warning".into());
        let en = format_share_text(&a, &units, false);
        assert!(en.contains("DWD: Official WARNING of WIND GUSTS"), "{en}");
        assert!(en.contains("Berlin"), "{en}");
        assert!(en.contains("14:00"), "{en}");
        assert!(en.contains("Gale gusts are expected."), "{en}");
        assert!(en.contains("Secure loose objects."), "{en}");
        assert!(en.contains("https://example.org/warning"), "{en}");
        let de = format_share_text(&a, &units, true);
        assert!(de.contains("Amtliche WARNUNG vor WINDBÖEN"), "{de}");
        assert!(de.contains("Es treten Sturmböen auf."), "{de}");
        // A cancellation uses the localized all-clear badge and still shares text.
        let mut cancel = a.clone();
        cancel.is_cancel = true;
        let text = format_share_text(&cancel, &units, false);
        assert!(text.contains("All-clear"), "{text}");
    }

    #[test]
    fn meteoalarm_warnings_stay_separate_by_cap_identifier() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let mut a = alert(1, AlertSource::Dwd, "moderate", false);
        a.onset = "2026-12-17T18:00:00+01:00".into();
        a.expires = Some("2026-12-17T23:59:00+01:00".into());
        a.headline_de = Some("Gelb Wind".into());
        a.headline_en = Some("Yellow Wind".into());
        a.alert_source_label = Some("MeteoAlarm".into());
        a.external_id = Some("2.49.0.0.380.3.IT.261217114632.069".into());
        let mut b = a.clone();
        b.id = 2;
        b.onset = "2026-12-17T18:00:00+01:00".into();
        b.expires = Some("2026-12-19T18:59:00+01:00".into());
        b.external_id = Some("2.49.0.0.380.3.IT.261217114632.070".into());
        let now = api::parse_ts("2026-12-17T19:00:00+01:00").unwrap().with_timezone(&Utc);
        let resp = AlertsResponse { alerts: vec![a.clone(), b], location: None, civil_failed: false, civil_fetched_at: None };
        assert_eq!(grouped_visible_alerts(&resp, now, &units).len(), 2);
        // Same CAP id merges its overlapping windows.
        let mut same_id = a.clone();
        same_id.id = 3;
        same_id.expires = Some("2026-12-18T18:00:00+01:00".into());
        let resp = AlertsResponse { alerts: vec![a, same_id], location: None, civil_failed: false, civil_fetched_at: None };
        assert_eq!(grouped_visible_alerts(&resp, now, &units).len(), 1);
    }

    fn alert(id: i64, source: AlertSource, severity: &str, is_cancel: bool) -> Alert {
        let mut alert: Alert =
            serde_json::from_str::<AlertsResponse>(include_str!("../../../tests/fixtures/alerts.json")).unwrap()
                .alerts
                .remove(0);
        alert.id = id;
        alert.source = source;
        alert.severity = Some(severity.into());
        alert.is_cancel = is_cancel;
        alert.external_id = is_civil(&alert).then(|| format!("nina-{id}"));
        alert
    }

    #[test]
    fn civil_alerts_sort_before_dwd_and_cancellations() {
        let nina = alert(1, AlertSource::Nina, "minor", false);
        let dwd_extreme = alert(2, AlertSource::Dwd, "extreme", false);
        let dwd_minor = alert(3, AlertSource::Dwd, "minor", false);
        let cancel = alert(4, AlertSource::Nina, "severe", true);
        let mut list = vec![&cancel, &dwd_minor, &nina, &dwd_extreme];
        sort_alerts(&mut list);
        assert_eq!(list.iter().map(|a| a.id).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn civil_alerts_survive_a_failed_civil_fetch_until_they_end_or_24h() {
        let now = 2_000_000_000i64;
        let stamp = |offset_secs: i64| {
            DateTime::<Utc>::from_timestamp(now + offset_secs, 0).unwrap().to_rfc3339()
        };
        let mut civil = alert(1, AlertSource::Nina, "severe", false);
        civil.expires = Some(stamp(3600));
        let mut expired = alert(2, AlertSource::Katwarn, "severe", false);
        expired.expires = Some(stamp(-60));
        let mut dwd_old = alert(3, AlertSource::Dwd, "moderate", false);
        dwd_old.expires = Some(stamp(3600));
        let previous = AlertsResponse {
            alerts: vec![civil.clone(), expired, dwd_old],
            location: None,
            civil_failed: false,
            civil_fetched_at: Some(now - 3600),
        };
        let mut fresh = AlertsResponse {
            alerts: vec![alert(4, AlertSource::Dwd, "minor", false)],
            location: None,
            civil_failed: true,
            civil_fetched_at: None,
        };
        carry_civil_alerts(&mut fresh, Some((&previous, now - 3600)), now);
        assert_eq!(fresh.alerts.iter().map(|a| a.id).collect::<Vec<_>>(), vec![4, 1]);
        assert_eq!(fresh.civil_fetched_at, Some(now - 3600));
        assert!(fresh.civil_failed);

        // Older than 24 hours: no carry-over and no stale complete stamp.
        let mut late = AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: true,
            civil_fetched_at: None,
        };
        let old = AlertsResponse {
            alerts: vec![civil],
            location: None,
            civil_failed: false,
            civil_fetched_at: Some(now - CIVIL_FALLBACK_MAX_AGE_SECS),
        };
        carry_civil_alerts(&mut late, Some((&old, now - CIVIL_FALLBACK_MAX_AGE_SECS)), now + 1);
        assert!(late.alerts.is_empty());
        assert_eq!(late.civil_fetched_at, None);

        // A complete answer records its time.
        let mut complete = AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        };
        carry_civil_alerts(&mut complete, None, now);
        assert_eq!(complete.civil_fetched_at, Some(now));
    }

    #[test]
    fn status_note_distinguishes_incomplete_and_failed_updates() {
        let units = crate::units::Units::from_keys("c", "kmh", "hpa", "mm", "m", false, false);
        let complete = AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: false,
            civil_fetched_at: Some(1),
        };
        let incomplete = AlertsResponse {
            alerts: Vec::new(),
            location: None,
            civil_failed: true,
            civil_fetched_at: Some(1),
        };
        let saved = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        assert_eq!(status_note(Some(&complete), Some(saved), false, &units), None);
        assert_eq!(
            status_note(Some(&incomplete), Some(saved), false, &units).as_deref(),
            Some("Warnings could not be updated"),
        );
        assert_eq!(
            status_note(None, None, true, &units).as_deref(),
            Some("Warnings could not be updated"),
        );
        let with_time = status_note(Some(&complete), Some(saved), true, &units).unwrap();
        assert!(with_time.contains("showing the status from"), "{with_time}");
        // A failed refresh after an earlier partial answer still names the time.
        let partial_failed = status_note(Some(&incomplete), Some(saved), true, &units).unwrap();
        assert!(partial_failed.contains("showing the status from"), "{partial_failed}");
        // The older civil fetch time wins over the newer partial fetch time.
        let civil = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
        let local: chrono::DateTime<chrono::Local> = civil.into();
        assert!(
            partial_failed.contains(&units.clock(&local.fixed_offset())),
            "{partial_failed}",
        );
    }

    #[test]
    fn cached_partial_civil_alerts_expire_after_24h() {
        let now = 2_000_000_000i64;
        let stamp = |offset_secs: i64| {
            DateTime::<Utc>::from_timestamp(now + offset_secs, 0).unwrap().to_rfc3339()
        };
        let mut civil = alert(1, AlertSource::Nina, "severe", false);
        civil.expires = Some(stamp(3600));
        let dwd = alert(2, AlertSource::Dwd, "moderate", false);
        let base = AlertsResponse {
            alerts: vec![dwd.clone(), civil.clone()],
            location: None,
            civil_failed: true,
            civil_fetched_at: Some(now - CIVIL_FALLBACK_MAX_AGE_SECS),
        };
        // Exactly 24 hours old still counts as fresh.
        let mut at_limit = base.clone();
        expire_carried_civil(&mut at_limit, now);
        assert_eq!(at_limit.alerts.len(), 2);

        let mut expired = base.clone();
        expire_carried_civil(&mut expired, now + 1);
        assert_eq!(expired.alerts.len(), 1);
        assert!(!is_civil(&expired.alerts[0]));
        assert_eq!(expired.civil_fetched_at, None);
        assert!(expired.civil_failed);

        // A cached partial entry without a complete timestamp keeps only DWD.
        let mut unstamped = base;
        unstamped.civil_fetched_at = None;
        expire_carried_civil(&mut unstamped, now);
        assert_eq!(unstamped.alerts.len(), 1);

        // The shared cache read path applies the same expiry.
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-civil-expire-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = crate::cache::Cache::new(dir.clone());
        let old = AlertsResponse {
            alerts: vec![dwd, civil],
            location: None,
            civil_failed: true,
            civil_fetched_at: Some(now - CIVIL_FALLBACK_MAX_AGE_SECS - 10),
        };
        cache.save("alerts", 52.52, 13.405, &old);
        let (loaded, _) = crate::provider::cached_alerts(
            &cache, 52.52, 13.405, crate::cache::MAX_AGE_SECS,
        ).expect("cached alerts");
        assert_eq!(loaded.alerts.len(), 1);
        assert!(!is_civil(&loaded.alerts[0]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_active_civil_alerts_trigger_the_red_backdrop() {
        let now = Utc::now();
        let active = alert(1, AlertSource::Katwarn, "moderate", false);
        let mut cancel = alert(2, AlertSource::Nina, "minor", true);
        cancel.expires = Some("2099-01-01T00:00:00+01:00".into());
        let mut active = active;
        active.expires = Some("2099-01-01T00:00:00+01:00".into());
        let resp = AlertsResponse {
            alerts: vec![cancel.clone()],
            location: None,
            civil_failed: false,
            civil_fetched_at: None,
        };
        assert!(!has_active_civil_alert(&resp, now));
        assert!(has_active_civil_alert(
            &AlertsResponse { alerts: vec![active], location: None, civil_failed: false, civil_fetched_at: None },
            now
        ));
        assert_eq!(source_label(AlertSource::Katwarn), "KATWARN");
    }

    #[test]
    fn alert_category_handles_compounds_and_word_boundaries() {
        let with_event = |en: Option<&str>, de: Option<&str>| {
            let mut a = alert(1, AlertSource::Dwd, "Severe", false);
            a.event_en = en.map(Into::into);
            a.event_de = de.map(Into::into);
            a
        };
        assert_eq!(AlertCategory::classify(&with_event(None, Some("Sturmflut"))), AlertCategory::FloodCoastal);
        assert_eq!(AlertCategory::classify(&with_event(Some("Storm Surge"), None)), AlertCategory::FloodCoastal);
        assert_eq!(AlertCategory::classify(&with_event(Some("Storm-surge"), None)), AlertCategory::FloodCoastal);
        assert_eq!(AlertCategory::classify(&with_event(None, Some("Schneesturm"))), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Snowstorm"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Snöstorm"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Isstorm"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Ice Storm"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Winter Storm Warning"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Snow Squall Warning"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Freezing Drizzle Advisory"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Red Rainstorm Warning Signal"), None)), AlertCategory::Rain);
        assert_eq!(AlertCategory::classify(&with_event(Some("Heat Event"), None)), AlertCategory::Heat);
        assert_eq!(AlertCategory::classify(&with_event(Some("Flood Event"), None)), AlertCategory::FloodCoastal);
        assert_eq!(AlertCategory::classify(&with_event(Some("Weather Notice"), None)), AlertCategory::Other);
        assert_eq!(AlertCategory::classify(&with_event(Some("Frost Advice"), None)), AlertCategory::Frost);
        assert_eq!(AlertCategory::classify(&with_event(None, Some("Hagel"))), AlertCategory::Other);
        assert_eq!(AlertCategory::classify(&with_event(None, Some("Warnung gelb"))), AlertCategory::Other);
        assert_eq!(AlertCategory::classify(&with_event(Some("Risque de gel"), None)), AlertCategory::Frost);
        assert_eq!(AlertCategory::classify(&with_event(Some("Vent violent"), None)), AlertCategory::Wind);
        assert_eq!(AlertCategory::classify(&with_event(Some("Black Ice"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("icing"), None)), AlertCategory::SnowIce);
        assert_eq!(AlertCategory::classify(&with_event(Some("Very Hot Weather Warning"), None)), AlertCategory::Heat);
        assert_eq!(AlertCategory::classify(&with_event(Some("Cold Weather Warning"), None)), AlertCategory::Frost);
        assert_eq!(AlertCategory::classify(&with_event(Some("Low Temperature Advisory"), None)), AlertCategory::Frost);
        assert_eq!(AlertCategory::classify(&with_event(Some("Coastal Gale"), None)), AlertCategory::Wind);
        assert_eq!(severity_color(Some(" Severe ")), (1.0, 0.47, 0.0));
        assert_eq!(severity_color(Some("EXTREME")), (0.878, 0.106, 0.141));
    }
}
