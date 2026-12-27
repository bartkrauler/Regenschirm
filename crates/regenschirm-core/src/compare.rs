//! Side-by-side comparison of saved places. Reads the same cache entries as
//! the dashboard (`current`, `weather` keyed by flags, and provider alerts via
//! `provider::cached_alerts`), fetching missing or stale entries only when
//! `fetch_stale` is set so opening compare normally adds no network traffic.

use crate::api::{self, AlertsResponse, CurrentResponse, WeatherResponse};
use crate::cache::{Cache, weather_key};
use crate::daily;
use crate::location::SavedLocation;
use crate::ttl;
use chrono::{Duration, NaiveDate, Utc};

#[derive(Debug, Clone, PartialEq)]
pub struct CompareDay {
    pub date: NaiveDate,
    pub tmin: Option<f64>,
    pub tmax: Option<f64>,
    pub icon: Option<String>,
    pub precip_sum: f64,
    pub precip_known: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaceComparison {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub temperature: Option<f64>,
    pub icon: Option<String>,
    pub condition: Option<String>,
    pub alert_count: u32,
    pub max_alert_severity: Option<String>,
    pub has_civil_alert: bool,
    pub days: Vec<CompareDay>,
}

/// Load current, forecast and alerts within their normal TTLs. With
/// `fetch_stale`, refetch missing/stale current and forecast entries and
/// alerts when the provider supports warnings; failed fetches stay `None`.
fn load_or_fetch(
    cache: &Cache,
    place: &SavedLocation,
    tz: &str,
    fetch_stale: bool,
    extend: bool,
    confidence: bool,
    now: chrono::DateTime<Utc>,
) -> (Option<CurrentResponse>, Option<WeatherResponse>, Option<AlertsResponse>) {
    let mut current = cache
        .load::<CurrentResponse>("current", place.lat, place.lon, ttl::CURRENT_TTL_SECS as i64)
        .map(|(v, _)| v);
    let mut weather = cache
        .load::<WeatherResponse>(&weather_key(extend, confidence), place.lat, place.lon, ttl::WEATHER_TTL_SECS as i64)
        .map(|(v, _)| v);
    let mut alerts = crate::provider::cached_alerts(
        cache, place.lat, place.lon, ttl::ALERTS_TTL_SECS as i64,
    ).map(|(v, _)| v);
    if fetch_stale && (current.is_none() || weather.is_none()) {
        if current.is_none() {
            current = api::current_weather(place.lat, place.lon, tz).ok();
            if let Some(c) = &current {
                cache.save("current", place.lat, place.lon, c);
            }
        }
        if weather.is_none() {
            // Same local-midnight window and flags as the main forecast fetch,
            // so the shared cache entry stays usable by the dashboard.
            let start = ttl::day_start(now.with_timezone(&chrono::Local));
            let date = start.to_rfc3339();
            let last = (start + Duration::days(10)).to_rfc3339();
            weather = api::weather(cache, place.lat, place.lon, &date, &last, tz, extend, confidence).ok();
            if let Some(w) = &weather {
                cache.save(&weather_key(extend, confidence), place.lat, place.lon, w);
            }
        }
    }
    if fetch_stale && alerts.is_none()
        && crate::provider::capabilities_for(place.lat, place.lon).warnings
    {
        // Failed refresh: keep showing the stored answer while it is at most a day old.
        alerts = crate::provider::alerts_cached(cache, place.lat, place.lon, tz)
            .ok()
            .or_else(|| {
                crate::provider::cached_alerts(cache, place.lat, place.lon, crate::cache::MAX_AGE_SECS)
                    .map(|(value, _)| value)
            });
    }
    (current, weather, alerts)
}

/// Count visible non-cancellation alerts and summarize max severity and whether
/// any civil-protection warning is present.
fn alert_summary(resp: Option<&AlertsResponse>, now: chrono::DateTime<Utc>) -> (u32, Option<String>, bool) {
    let Some(resp) = resp else { return (0, None, false) };
    let mut count = 0u32;
    let mut max_rank = -1;
    let mut max_severity = None;
    let mut civil = false;
    for alert in crate::alerts::visible_alerts(resp, now) {
        if alert.is_cancel {
            continue;
        }
        count += 1;
        if crate::alerts::is_civil(alert) {
            civil = true;
        }
        let rank = crate::alerts::severity_rank(alert.severity.as_deref());
        if rank > max_rank {
            max_rank = rank;
            max_severity = alert.severity.clone();
        }
    }
    (count, max_severity, civil)
}

/// One entry per saved place (same order), with up to five forecast days.
pub fn compare_places(
    cache: &Cache,
    places: &[SavedLocation],
    tz: &str,
    fetch_stale: bool,
    extend: bool,
    confidence: bool,
    now: chrono::DateTime<Utc>,
) -> Vec<PlaceComparison> {
    // Cap the fan-out: one thread per place would fire ~3 requests each at once.
    crate::provider::map_ordered(places, 4, |place| {
        let (current, weather, alerts) =
            load_or_fetch(cache, place, tz, fetch_stale, extend, confidence, now);
        let days = weather
            .as_ref()
            .map(|w| {
                daily::days_for(w)
                    .into_iter()
                    .take(5)
                    .map(|d| CompareDay {
                        date: d.date,
                        tmin: d.tmin,
                        tmax: d.tmax,
                        icon: d.icon,
                        precip_sum: d.precip_sum,
                        precip_known: d.precip_known,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (alert_count, max_alert_severity, has_civil_alert) =
            alert_summary(alerts.as_ref(), now);
        PlaceComparison {
            name: place.name.clone(),
            lat: place.lat,
            lon: place.lon,
            temperature: current.as_ref().and_then(|c| c.weather.temperature),
            icon: current.as_ref().and_then(|c| c.weather.icon.clone()),
            condition: current.as_ref().and_then(|c| c.weather.condition.clone()),
            alert_count,
            max_alert_severity,
            has_civil_alert,
            days,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{CurrentWeather, WeatherRecord};
    use chrono::DateTime;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "regenschirm-compare-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn current(temp: f64, icon: &str, condition: &str) -> CurrentResponse {
        CurrentResponse {
            weather: CurrentWeather {
                timestamp: "2026-12-15T12:00:00+01:00".into(),
                source_id: None,
                icon: Some(icon.into()),
                condition: Some(condition.into()),
                temperature: Some(temp),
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
            },
            sources: Vec::new(),
            fallback: false,
        }
    }

    fn multi_day_weather(base_temp: f64) -> WeatherResponse {
        let mut weather = Vec::new();
        for day in 0..6 {
            weather.push(WeatherRecord {
                timestamp: format!("2026-12-{:02}T12:00:00+01:00", 15 + day),
                temperature: Some(base_temp + day as f64),
                precipitation: Some(if day == 0 { 2.0 } else { 0.0 }),
                precipitation_probability: Some(30.0),
                relative_humidity: None,
                condition: Some("dry".into()),
                icon: Some("clear-day".into()),
                solar: None,
                sunshine: None,
                wind_speed: None,
                wind_direction: None,
                wind_gust_speed: None,
            });
        }
        WeatherResponse {
            weather,
            fallback: false,
            days4_10_open_meteo: false,
            daily: Vec::new(),
            hourly_open_meteo: false,
            confidence: Vec::new(),
            confidence_open_meteo: false,
        }
    }

    #[test]
    fn compare_snapshot_reads_preview_cache_and_caps_at_five_days() {
        let dir = scratch("snapshot");
        let cache = Cache::new(dir);
        let places = vec![
            SavedLocation { name: "Berlin".into(), lat: 52.52, lon: 13.405, alert_filter: None },
            SavedLocation { name: "Hamburg".into(), lat: 53.55, lon: 9.99, alert_filter: None },
        ];
        cache.save("current", 52.52, 13.405, &current(4.5, "cloudy", "dry"));
        cache.save(&weather_key(false, false), 52.52, 13.405, &multi_day_weather(3.0));
        cache.save("current", 53.55, 9.99, &current(6.0, "rain", "rain"));
        let mut alerts: AlertsResponse =
            serde_json::from_str(include_str!("../../../tests/fixtures/alerts.json")).unwrap();
        alerts.alerts[0].expires = Some("2099-01-01T00:00:00+01:00".into());
        alerts.alerts[0].severity = Some("severe".into());
        cache.save("alerts", 52.52, 13.405, &alerts);
        // No weather cache for Hamburg, fetch_stale=false keeps it empty.
        let now = DateTime::parse_from_rfc3339("2026-12-15T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let snap = compare_places(&cache, &places, "Europe/Berlin", false, false, false, now);
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].name, "Berlin");
        assert_eq!(snap[0].temperature, Some(4.5));
        assert_eq!(snap[0].icon.as_deref(), Some("cloudy"));
        assert_eq!(snap[0].alert_count, 1);
        assert_eq!(snap[0].max_alert_severity.as_deref(), Some("severe"));
        assert!(!snap[0].has_civil_alert);
        assert_eq!(snap[0].days.len(), 5, "only three to five days are compared");
        assert_eq!(snap[0].days[0].date.to_string(), "2026-12-15");
        assert_eq!(snap[0].days[0].tmin, Some(3.0));
        assert_eq!(snap[0].days[0].tmax, Some(3.0));
        assert_eq!(snap[0].days[0].precip_sum, 2.0);
        assert_eq!(snap[0].days[4].date.to_string(), "2026-12-19");
        assert_eq!(snap[1].name, "Hamburg");
        assert_eq!(snap[1].temperature, Some(6.0));
        assert_eq!(snap[1].alert_count, 0);
        assert_eq!(snap[1].max_alert_severity, None);
        assert!(!snap[1].has_civil_alert);
        assert!(snap[1].days.is_empty());
        let _ = std::fs::remove_dir_all(cache.base_dir());
    }
}
