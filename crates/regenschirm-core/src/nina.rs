//! NINA / MoWaS / KATWARN / BIWAPP warnings from warnung.bund.de.
//! The dashboard answer carries one entry per active warning; the detail
//! answer is a CAP profile with one `info` block per language.

use crate::api::{self, Alert, AlertSource, ApiResult};
use serde::Deserialize;

const NINA_BASE: &str = "https://warnung.bund.de/api31";
const DASHBOARD_LIMIT: u64 = 2 * 1024 * 1024;
const WARNING_LIMIT: u64 = 1024 * 1024;
const MAX_DETAIL_FETCHES: usize = 6;

/// Convert a 9-digit DWD Warncell into the 12-digit Amtlicher Regionalschlüssel
/// used by the NINA dashboard. Cells starting with 5 or 9 are not geographic
/// county cells and have no ARS. Prefix `7` covers city districts nationwide
/// (e.g. Bielefeld `705711101`, München `709162001`), so it maps to the county.
pub fn ars_from_warn_cell(warn_cell_id: i64) -> Option<String> {
    let cell = warn_cell_id.to_string();
    if cell.len() != 9 {
        return None;
    }
    let digits = cell.as_bytes();
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    match digits[0] {
        b'1' | b'7' | b'8' => Some(format!("{}0000000", &cell[1..6])),
        _ => None,
    }
}

/// Strip the small HTML subset used in CAP texts. Tags are removed (with
/// `<br>` becoming a newline), entities are decoded afterwards so decoded
/// angle brackets cannot turn into markup, and runs of blank lines collapse.
pub fn clean_html(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            text.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let tag: String = rest[start + 1..start + end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if tag == "br" || tag == "br/" {
            text.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    text.push_str(rest);

    let text = text
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let text = text.replace("\r\n", "\n").replace('\r', "\n");

    let mut lines: Vec<&str> = Vec::new();
    let mut empty_run = 0;
    for line in text.split('\n') {
        let line = line.trim_end();
        if line.trim().is_empty() {
            empty_run += 1;
            if empty_run > 1 {
                continue;
            }
            lines.push("");
        } else {
            empty_run = 0;
            lines.push(line);
        }
    }
    while lines.first() == Some(&"") {
        lines.remove(0);
    }
    lines.join("\n").trim_end().to_string()
}

/// Trust boundary before interpolating an id into a URL path.
pub fn is_safe_warning_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Fetch all non-DWD warnings for an ARS. Detail failures fall back to the
/// dashboard headline; the dashboard request itself is the only hard error.
pub fn fetch_for_ars(ars: &str) -> ApiResult<Vec<Alert>> {
    if ars.len() != 12 || !ars.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid ARS: {ars}"));
    }
    let dashboard: Vec<DashboardItem> = api::get_json_url_limited(
        &format!("{NINA_BASE}/dashboard/{ars}.json"),
        &[],
        DASHBOARD_LIMIT,
    )?;

    let mut usable = usable_items(dashboard);
    // Active warnings first so cancellations cannot crowd them out of the cap.
    usable.sort_by_key(|item| item.msg_type().is_some_and(|m| m.eq_ignore_ascii_case("cancel")));

    // Only the first details are fetched; every warning beyond that still
    // becomes an alert with its dashboard headline instead of disappearing.
    let details: Vec<Option<Warning>> = std::thread::scope(|scope| {
        usable
            .iter()
            .take(MAX_DETAIL_FETCHES)
            .map(|item| {
                let id = item.id.clone();
                scope.spawn(move || {
                    api::get_json_url_limited::<Warning>(
                        &format!("{NINA_BASE}/warnings/{id}.json"),
                        &[],
                        WARNING_LIMIT,
                    )
                    .ok()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().unwrap_or(None))
            .collect()
    });

    Ok(assemble_alerts(usable, details))
}

/// One alert per usable dashboard item; `details[i]` may be missing when the
/// detail cap or a failed request left only the headline.
fn assemble_alerts(items: Vec<DashboardItem>, details: Vec<Option<Warning>>) -> Vec<Alert> {
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            alert_from(item, details.get(index).and_then(|detail| detail.as_ref()))
        })
        .collect()
}

/// Drop unsafe ids (URL path injection) and DWD items, which are already
/// supplied by Bright Sky.
fn usable_items(items: Vec<DashboardItem>) -> Vec<DashboardItem> {
    items.into_iter()
        .filter(|item| is_safe_warning_id(&item.id) && !is_dwd(item))
        .collect()
}

fn is_dwd(item: &DashboardItem) -> bool {
    item.provider().is_some_and(|p| p.eq_ignore_ascii_case("DWD"))
        || item.id.to_ascii_lowercase().starts_with("dwd.")
}

fn source_for(provider: Option<&str>) -> AlertSource {
    match provider.map(str::to_ascii_uppercase).as_deref() {
        Some("MOWAS") => AlertSource::Nina,
        Some("KATWARN") => AlertSource::Katwarn,
        Some("BIWAPP") => AlertSource::Biowapp,
        Some("LHP") => AlertSource::Lhp,
        Some("POLICE") => AlertSource::Police,
        _ => AlertSource::Nina,
    }
}

/// Stable positive i64 id for an external warning id, used where `Alert.id`
/// needs an integer; `external_id` keeps the original string for dedup.
fn fnv1a_i64(input: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash & 0x7fff_ffff_ffff_ffff) as i64
}

fn alert_from(item: &DashboardItem, detail: Option<&Warning>) -> Option<Alert> {
    if !is_safe_warning_id(&item.id) {
        return None;
    }
    // Prefer CAP detail (per-language blocks); fall back to the dashboard item
    // when the detail request was skipped by the cap or failed.
    let infos = detail.map(|d| d.info.as_slice()).unwrap_or_default();
    let de = infos
        .iter()
        .find(|info| info.language.as_deref().is_some_and(|l| l.eq_ignore_ascii_case("de")))
        .or_else(|| infos.first());
    let en = infos
        .iter()
        .find(|info| info.language.as_deref().is_some_and(|l| l.eq_ignore_ascii_case("en")));

    let headline_de = de.and_then(|i| i.headline.clone()).or_else(|| item.headline());
    let headline_en = en.and_then(|i| i.headline.clone());
    let msg_type = detail
        .and_then(|d| d.msg_type.clone())
        .or_else(|| item.msg_type());
    // Providers signal cancellations three ways: msgType Cancel, CAP response
    // AllClear, or a German "Entwarnung" headline.
    let response_clear = infos.iter().any(|info| {
        info.response_type
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("allclear"))
    });
    let is_cancel = msg_type.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("cancel"))
        || response_clear
        || headline_de
            .as_deref()
            .is_some_and(|h| h.to_ascii_lowercase().starts_with("entwarnung"));

    let severity = de
        .and_then(|i| i.severity.clone())
        .or_else(|| infos.first().and_then(|i| i.severity.clone()))
        .or_else(|| item.severity())
        .map(|s| s.to_ascii_lowercase());
    let onset = de
        .and_then(|i| i.effective.clone())
        .or_else(|| detail.and_then(|d| d.sent.clone()))
        .or_else(|| item.sent.clone())
        .or_else(|| item.effective.clone())
        .unwrap_or_default();
    let expires = de
        .and_then(|i| i.expires.clone())
        .or_else(|| infos.first().and_then(|i| i.expires.clone()))
        .or_else(|| item.expires.clone())
        .or_else(|| item.data().and_then(|d| d.expires.clone()));
    let sender_name = de
        .and_then(|i| {
            i.parameter
                .iter()
                .find(|p| p.value_name.eq_ignore_ascii_case("sender_langname"))
                .map(|p| p.value.clone())
        })
        .or_else(|| de.and_then(|i| i.sender_name.clone()))
        .or_else(|| infos.first().and_then(|i| i.sender_name.clone()));
    let area_desc = de
        .and_then(|i| i.area.first().map(|a| a.area_desc.clone()))
        .or_else(|| infos.first().and_then(|i| i.area.first().map(|a| a.area_desc.clone())))
        .filter(|s| !s.is_empty());
    let event_de = de.and_then(|i| i.event.clone());
    let event_en = en.and_then(|i| i.event.clone());
    let description_de = de.and_then(|i| i.description.clone()).map(|s| clean_html(&s));
    let description_en = en.and_then(|i| i.description.clone()).map(|s| clean_html(&s));
    let instruction_de = de.and_then(|i| i.instruction.clone()).map(|s| clean_html(&s));
    let instruction_en = en.and_then(|i| i.instruction.clone()).map(|s| clean_html(&s));

    Some(Alert {
        id: fnv1a_i64(&item.id),
        severity,
        onset,
        expires,
        event_de,
        event_en,
        headline_de,
        headline_en,
        description_de,
        description_en,
        instruction_de,
        instruction_en,
        source: source_for(item.provider().as_deref()),
        is_civil: Some(true),
        alert_source_label: None,
        external_id: Some(item.id.clone()),
        area_desc,
        sender_name,
        url: None,
        is_cancel,
        scope: crate::api::WarningScope::Commune,
    })
}

#[derive(Debug, Clone, Deserialize, Default)]
struct DashboardItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    sent: Option<String>,
    #[serde(default)]
    effective: Option<String>,
    #[serde(default)]
    expires: Option<String>,
    #[serde(default, alias = "msgType")]
    msg_type: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    headline: Option<String>,
    #[serde(default)]
    payload: Option<DashboardPayload>,
    #[serde(default, rename = "i18nTitle")]
    i18n_title: Option<I18nTitle>,
}

// Dashboard items carry fields either under `payload.data` or at the top
// level depending on provider/version; prefer the nested copy, then fall back.
impl DashboardItem {
    fn data(&self) -> Option<&DashboardData> {
        self.payload.as_ref()?.data.as_ref()
    }
    fn provider(&self) -> Option<String> {
        self.data()
            .and_then(|d| d.provider.clone())
            .or_else(|| self.provider.clone())
    }
    fn severity(&self) -> Option<String> {
        self.data()
            .and_then(|d| d.severity.clone())
            .or_else(|| self.severity.clone())
    }
    fn msg_type(&self) -> Option<String> {
        self.data()
            .and_then(|d| d.msg_type.clone())
            .or_else(|| self.msg_type.clone())
    }
    fn headline(&self) -> Option<String> {
        self.data()
            .and_then(|d| d.headline.clone())
            .or_else(|| self.headline.clone())
            .or_else(|| self.i18n_title.as_ref().and_then(|t| t.de.clone()))
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
struct DashboardPayload {
    #[serde(default)]
    data: Option<DashboardData>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct DashboardData {
    #[serde(default)]
    headline: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default, alias = "msgType")]
    msg_type: Option<String>,
    #[serde(default)]
    expires: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct I18nTitle {
    #[serde(default)]
    de: Option<String>,
}

/// CAP warning detail from `/warnings/{id}.json`.
#[derive(Debug, Clone, Deserialize, Default)]
struct Warning {
    #[serde(default)]
    sent: Option<String>,
    #[serde(default, alias = "msgType")]
    msg_type: Option<String>,
    #[serde(default)]
    info: Vec<Info>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct Info {
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    effective: Option<String>,
    #[serde(default)]
    expires: Option<String>,
    #[serde(default)]
    headline: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
    #[serde(default, rename = "senderName")]
    sender_name: Option<String>,
    #[serde(default, rename = "responseType", deserialize_with = "string_or_vec")]
    response_type: Vec<String>,
    #[serde(default)]
    parameter: Vec<Parameter>,
    #[serde(default)]
    area: Vec<Area>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct Parameter {
    #[serde(default, rename = "valueName")]
    value_name: String,
    #[serde(default)]
    value: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct Area {
    #[serde(default, rename = "areaDesc")]
    area_desc: String,
}

/// CAP allows either a single string or an array for repeatable fields.
fn string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
        None,
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(value) => vec![value],
        OneOrMany::Many(values) => values,
        OneOrMany::None => Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dashboard() -> Vec<DashboardItem> {
        serde_json::from_str(include_str!("../../../tests/fixtures/nina_dashboard.json")).unwrap()
    }

    fn warning() -> Warning {
        serde_json::from_str(include_str!("../../../tests/fixtures/nina_warning_mowas.json")).unwrap()
    }

    #[test]
    fn ars_mapping_covers_states_counties_and_special_cells() {
        assert_eq!(ars_from_warn_cell(711_000_101).as_deref(), Some("110000000000"));
        assert_eq!(ars_from_warn_cell(702_000_106).as_deref(), Some("020000000000"));
        assert_eq!(ars_from_warn_cell(803_159_016).as_deref(), Some("031590000000"));
        assert_eq!(ars_from_warn_cell(109_162_000).as_deref(), Some("091620000000"));
        assert_eq!(ars_from_warn_cell(709_162_001).as_deref(), Some("091620000000"));
        assert_eq!(ars_from_warn_cell(705_711_101).as_deref(), Some("057110000000"));
        assert_eq!(ars_from_warn_cell(704_011_001).as_deref(), Some("040110000000"));
        assert_eq!(ars_from_warn_cell(501_000_001), None);
        assert_eq!(ars_from_warn_cell(901_000_001), None);
        assert_eq!(ars_from_warn_cell(110_000_000).as_deref(), Some("100000000000"));
        assert_eq!(ars_from_warn_cell(11_000_000), None);
    }

    #[test]
    fn biwapp_provider_maps_to_its_own_source() {
        assert_eq!(source_for(Some("BIWAPP")), AlertSource::Biowapp);
        assert_eq!(source_for(Some("biwapp")), AlertSource::Biowapp);
        assert_eq!(source_for(Some("MOWAS")), AlertSource::Nina);
    }

    #[test]
    fn clean_html_decodes_ampersand_last() {
        assert_eq!(clean_html("a &amp;lt; b"), "a &lt; b");
        assert_eq!(clean_html("a &amp; b"), "a & b");
    }

    #[test]
    fn warnings_beyond_the_detail_cap_stay_visible() {
        let items: Vec<DashboardItem> = serde_json::from_value(serde_json::json!(
            (0..8).map(|index| serde_json::json!({
                "id": format!("mowas.{index}"),
                "provider": "MOWAS",
                "severity": "minor",
                "headline": format!("Headline {index}"),
                "sent": "2026-12-13T10:00:00+01:00",
            })).collect::<Vec<_>>()
        ))
        .unwrap();
        let details: Vec<Option<Warning>> = (0..MAX_DETAIL_FETCHES).map(|_| None).collect();
        let alerts = assemble_alerts(items, details);
        assert_eq!(alerts.len(), 8);
        assert_eq!(alerts[7].headline(true), "Headline 7");
        assert!(alerts[7].description(true).is_empty());
    }

    #[test]
    fn dashboard_expires_survives_a_missing_detail() {
        let mut item = dashboard()[0].clone();
        item.expires = Some("2026-12-11T00:00:00+01:00".into());
        let a = alert_from(&item, None).unwrap();
        assert_eq!(a.expires.as_deref(), Some("2026-12-11T00:00:00+01:00"));
    }

    #[test]
    fn mowas_detail_maps_to_a_civil_alert() {
        let item = &dashboard()[0];
        let a = alert_from(item, Some(&warning())).unwrap();
        assert_eq!(a.source, AlertSource::Nina);
        assert_eq!(a.external_id.as_deref(), Some(item.id.as_str()));
        assert_eq!(a.severity.as_deref(), Some("severe"));
        assert!(!a.is_cancel);
        assert_eq!(a.area_desc.as_deref(), Some("Bennstedt OT Zörnitz"));
        assert_eq!(a.sender_name.as_deref(), Some("Integrierte Leitstelle Saalekreis"));
        assert_eq!(a.headline(true), "Gefahrstoffausbreitung – Lüften Sie nicht");
        assert!(a.description(true).contains('\n'), "{}", a.description(true));
        assert!(!a.description(true).contains("<br"));
        assert!(a.description(true).contains("\"Achtung\""));
    }

    #[test]
    fn katwarn_uses_its_own_source_label() {
        let detail: Warning =
            serde_json::from_str(include_str!("../../../tests/fixtures/nina_warning_katwarn.json")).unwrap();
        let a = alert_from(&dashboard()[1], Some(&detail)).unwrap();
        assert_eq!(a.source, AlertSource::Katwarn);
        assert_eq!(a.headline(true), "Rauchgase – Eschweiler-Röthgen");
        assert_eq!(a.severity.as_deref(), Some("moderate"));
    }

    #[test]
    fn dashboard_filters_dwd_and_unsafe_ids() {
        let items = usable_items(dashboard());
        assert_eq!(items.len(), 2, "{:?}", items.iter().map(|i| &i.id).collect::<Vec<_>>());
        assert!(items.iter().all(|i| !i.id.starts_with("dwd.")));
        assert!(items.iter().all(|i| i.id != "../x"));
        assert!(!is_safe_warning_id("../x"));
        assert!(!is_safe_warning_id(""));
        assert!(is_safe_warning_id("mow.DE-NI-OL-W015-20230121-001_20230121112659"));
    }

    #[test]
    fn all_clear_and_cancel_are_marked() {
        let mut detail = warning();
        detail.msg_type = Some("Cancel".into());
        let a = alert_from(&dashboard()[0], Some(&detail)).unwrap();
        assert!(a.is_cancel);

        let mut detail = warning();
        detail.info[0].response_type = vec!["AllClear".into()];
        let a = alert_from(&dashboard()[0], Some(&detail)).unwrap();
        assert!(a.is_cancel);

        let mut detail = warning();
        detail.msg_type = None;
        detail.info[0].headline = Some("Entwarnung: Gefahr vorbei".into());
        detail.info[0].response_type.clear();
        let a = alert_from(&dashboard()[0], Some(&detail)).unwrap();
        assert!(a.is_cancel);
    }

    #[test]
    fn dashboard_fallback_survives_a_missing_detail() {
        let a = alert_from(&dashboard()[0], None).unwrap();
        assert_eq!(a.headline(true), "Gefahrstoffausbreitung in der Saalekreis");
        assert_eq!(a.severity.as_deref(), Some("severe"));
        assert_eq!(a.onset, "2026-12-10T18:00:00+01:00");
    }

    #[test]
    fn clean_html_handles_breaks_tags_entities_and_blank_lines() {
        let input = "<p>Zeile 1<br/>Zeile 2<BR />Zeile 3<br>Zeile 4</p>\n\n\n\n<b>fett</b> &quot;zitiert&quot; &amp; &lt;ok&gt;&nbsp;Ende";
        let cleaned = clean_html(input);
        assert_eq!(
            cleaned,
            "Zeile 1\nZeile 2\nZeile 3\nZeile 4\n\nfett \"zitiert\" & <ok> Ende"
        );
        assert_eq!(clean_html("nur Text"), "nur Text");
    }

    #[test]
    fn hash_is_stable_and_positive() {
        let a = fnv1a_i64("mow.example");
        assert_eq!(a, fnv1a_i64("mow.example"));
        assert!(a >= 0);
        assert_ne!(a, fnv1a_i64("mow.example2"));
    }
}
