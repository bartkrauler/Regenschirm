//! Pure alert filtering, severity ranking and validity labels, plus the
//! combined DWD + civil-protection alert fetch.

use crate::api::{self, Alert, AlertSource, AlertsResponse, ApiResult};
use crate::i18n::{tr, tr_fmt};
use crate::nina;
use chrono::{DateTime, Datelike, Utc};

/// Bright Sky DWD alerts plus NINA/KATWARN/BIWAPP warnings for the location's
/// Warncell. A failing civil endpoint never hides the DWD warnings.
pub fn fetch_combined(lat: f64, lon: f64, tz: &str) -> ApiResult<AlertsResponse> {
    let mut resp = api::alerts(lat, lon, tz)?;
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
    Ok(resp)
}

pub fn is_civil(a: &Alert) -> bool {
    a.source != AlertSource::Dwd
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

pub fn severity_rank(s: Option<&str>) -> i32 {
    match s.unwrap_or("") {
        "extreme" => 3,
        "severe" => 2,
        "moderate" => 1,
        "minor" => 0,
        _ => -1,
    }
}

pub fn severity_color(s: Option<&str>) -> (f64, f64, f64) {
    match s.unwrap_or("") {
        "extreme" => (0.878, 0.106, 0.141),   // #e01b24
        "severe" => (1.0, 0.47, 0.0),         // #ff7800
        "moderate" => (0.965, 0.827, 0.176),  // #f6d32d
        "minor" => (0.208, 0.518, 0.894),     // #3584e4
        _ => (0.5, 0.5, 0.5),
    }
}

/// `"until {time}"` / `"from {time}"` validity label for an alert card.
pub fn alert_validity_text(a: &Alert, units: &crate::units::Units) -> String {
    let fmt = |s: &str| -> Option<String> {
        api::parse_ts(s).map(|ts| format!("{} {}", crate::viewmodel::weekday_short(ts.weekday()), units.clock(&ts)))
    };
    if let Some(exp) = a.expires.as_deref().and_then(fmt) {
        tr_fmt("until {time}", &[("time", &exp)])
    } else if let Some(on) = fmt(&a.onset) {
        tr_fmt("from {time}", &[("time", &on)])
    } else {
        String::new()
    }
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
        };
        assert!(!has_active_civil_alert(&resp, now));
        assert!(has_active_civil_alert(
            &AlertsResponse { alerts: vec![active], location: None, civil_failed: false },
            now
        ));
        assert_eq!(source_label(AlertSource::Katwarn), "KATWARN");
    }
}
