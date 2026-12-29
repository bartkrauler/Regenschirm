//! Israel Meteorological Service (IMS).
//!
//! Supplies daily city forecasts from IMS's public `CurrentDataXML` feed
//! (`isr_cities.xml`, ISO-8859-8 decoded lossily since English names, numbers
//! and tags are ASCII). Hourly charts and ERA5 history come from Open-Meteo;
//! warnings and polygons come from the shared MeteoAlarm Israel feed.

use super::registry::{ProviderSpec, TzRule, AlertsHandler, CurrentHandler, HistoryHandler, WeatherHandler};
use crate::api::{ApiResult, DailyForecast, WeatherResponse};
use crate::provider::{cached_get_bytes, finite_f64, xml};
use chrono::Utc;
use std::time::Duration as StdDuration;

const CITIES_XML_URL: &str = "https://ims.gov.il/sites/default/files/ims_data/xml_files/isr_cities.xml";
const BODY_LIMIT: u64 = 2 * 1024 * 1024;
const FORECAST_DAYS: usize = 7;

/// Source: <https://ims.gov.il/en/weather_codes> (codes used by IMS).
fn ims_condition_icon(code: &str) -> (&'static str, &'static str) {
    match code.trim() {
        "1250" => ("dry", "clear-day"),
        "1220" => ("dry", "partly-cloudy-day"),
        "1230" => ("dry", "cloudy"),
        "1570" => ("fog", "fog"),
        "1010" | "1260" => ("dry", "wind"),
        "1160" => ("fog", "fog"),
        "1300" => ("snow", "snow"),
        "1140" | "1530" | "1540" | "1560" | "1510" => ("rain", "rain"),
        "1020" => ("thunderstorm", "thunderstorm"),
        "1080" => ("sleet", "sleet"),
        "1070" | "1060" | "1520" => ("snow", "snow"),
        "1310" | "1580" => ("dry", "clear-day"),
        "1320" | "1590" => ("snow", "snow"),
        "1270" => ("dry", "partly-cloudy-day"),
        _ => ("dry", "partly-cloudy-day"),
    }
}

fn parse_daily_for(xml_text: &str, lat: f64, lon: f64) -> Option<(String, Vec<DailyForecast>)> {
    let mut best: Option<(f64, String, Vec<DailyForecast>)> = None;
    let mut rest = xml_text;
    while let Some(i) = rest.find("<Location>") {
        let seg = &rest[i + 10..];
        let Some(end) = seg.find("</Location>") else { break };
        let block = &seg[..end];
        rest = &seg[end + 11..];
        let Some(name) = xml::text(block, "LocationNameEng") else { continue };
        let (Some(cla), Some(clo)) = (xml::f64(block, "DisplayLat"), xml::f64(block, "DisplayLon")) else {
            continue;
        };
        let dist = crate::pollen::distance_km(lat, lon, cla, clo);
        let mut days = Vec::new();
        let mut t_rest = block;
        while let Some(j) = t_rest.find("<TimeUnitData>") {
            let tseg = &t_rest[j + 14..];
            let Some(tend) = tseg.find("</TimeUnitData>") else { break };
            let tb = &tseg[..tend];
            t_rest = &tseg[tend + 15..];
            let Some(date) = xml::text(tb, "Date") else { continue };
            let mut t_min: Option<f64> = None;
            let mut t_max: Option<f64> = None;
            let mut weather_code: Option<String> = None;
            let mut el_rest = tb;
            while let Some(k) = el_rest.find("<Element>") {
                let eseg = &el_rest[k + 9..];
                let Some(eend) = eseg.find("</Element>") else { break };
                let eb = &eseg[..eend];
                el_rest = &eseg[eend + 10..];
                let ename = xml::text(eb, "ElementName").unwrap_or_default();
                let eval = xml::text(eb, "ElementValue");
                match ename.as_str() {
                    "Minimum temperature" => t_min = eval.as_deref().and_then(finite_f64),
                    "Maximum temperature" => t_max = eval.as_deref().and_then(finite_f64),
                    "Weather code" => weather_code = eval,
                    _ => {}
                }
            }
            if t_min.is_some() || t_max.is_some() {
                let (cond, icon) = weather_code
                    .as_deref()
                    .map(ims_condition_icon)
                    .unwrap_or(("dry", "partly-cloudy-day"));
                days.push(DailyForecast {
                    date,
                    tmin: t_min,
                    tmax: t_max,
                    precipitation: None,
                    precipitation_q10: None,
                    precipitation_q90: None,
                    sunshine_min: None,
                    condition: Some(cond.to_string()),
                    icon: Some(icon.to_string()),
                });
            }
        }
        if !days.is_empty() && best.as_ref().is_none_or(|(bd, _, _)| dist < *bd) {
            best = Some((dist, name, days));
        }
    }
    best.map(|(_, name, days)| (name, days))
}

pub fn weather(lat: f64, lon: f64) -> ApiResult<WeatherResponse> {
    let mut om = crate::provider::open_meteo::weather(lat, lon)?;
    om.hourly_open_meteo = true;
    if let Ok(bytes) = cached_get_bytes(CITIES_XML_URL, &[], BODY_LIMIT, StdDuration::from_secs(1800)) {
        let text = String::from_utf8_lossy(&bytes);
        if let Some((_name, daily)) = parse_daily_for(&text, lat, lon) {
            let daily = crate::provider::ensure_today_daily(daily, &om.weather, lat, lon, Utc::now());
            let (daily, _) = crate::provider::append_aggregated_daily_tail(
                daily,
                &om.weather,
                FORECAST_DAYS,
            );
            om.daily = daily;
        }
    }
    Ok(om)
}

pub fn history_day(lat: f64, lon: f64, day: &str) -> ApiResult<Option<WeatherResponse>> {
    crate::provider::open_meteo::history_day(lat, lon, day)
}

pub(crate) const SPEC: ProviderSpec = ProviderSpec {
    iso_codes: &["IL"],
    tz: TzRule::IsraelDst,
    base_credits: &[(
        "Israel Meteorological Service (IMS)",
        "https://ims.gov.il/en/termOfuse",
    )],
    forecast_days: 7,
    current: CurrentHandler::OpenMeteoByDesign,
    weather: WeatherHandler::OpenMeteoHourlyByDesign(super::ims::weather),
    history: HistoryHandler::OpenMeteoByDesign(super::ims::history_day),
    alerts: AlertsHandler::MeteoAlarm,
    ..ProviderSpec::new(
        super::ProviderId::Ims,
        "ims",
        "Israel Meteorological Service (IMS)",
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ims_city_daily() {
        let xml = r#"<IsraelCitiesWeatherForecastMorning><Location><LocationMetaData><LocationNameEng>Jerusalem</LocationNameEng><DisplayLat>31.78</DisplayLat><DisplayLon>35.22</DisplayLon></LocationMetaData><TimeUnitData><Date>2026-12-21</Date><Element><ElementName>Maximum temperature</ElementName><ElementValue>16</ElementValue></Element><Element><ElementName>Minimum temperature</ElementName><ElementValue>9</ElementValue></Element><Element><ElementName>Weather code</ElementName><ElementValue>1230</ElementValue></Element></TimeUnitData></Location></IsraelCitiesWeatherForecastMorning>"#;
        let (name, days) = parse_daily_for(xml, 31.77, 35.21).unwrap();
        assert_eq!(name, "Jerusalem");
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].tmax, Some(16.0));
        assert_eq!(days[0].tmin, Some(9.0));
        assert_eq!(days[0].icon.as_deref(), Some("cloudy"));
        assert_eq!(ims_condition_icon("1250"), ("dry", "clear-day"));
        assert_eq!(ims_condition_icon("1220"), ("dry", "partly-cloudy-day"));
        assert_eq!(ims_condition_icon("1260"), ("dry", "wind"));
    }
}