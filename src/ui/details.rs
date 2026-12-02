//! Educational detail windows for the dashboard tiles.

use super::tint::{self, BLUE, GREEN, ORANGE, RED, VIOLET, YELLOW};
use crate::air::{AQI_BOUNDS, AqiLevel, UV_BOUNDS, UvLevel};
use crate::biowetter::{self, BioLevel, BiowetterReport};
use crate::fire_danger::{self, FireDangerReport};
use crate::i18n::{tr, tr_fmt};
use crate::pollen::PollenKind;
use crate::pressure::{Analysis, Influence, Trend};
use crate::settings::Settings;
use crate::units::{Units, WindUnit};
use crate::uv::DwdUvReport;
use adw::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Wind,
    Gusts,
    Pressure,
    Visibility,
    Humidity,
    DewPoint,
    CloudCover,
    Precipitation,
    Sunshine,
    Sunrise,
    Sunset,
    DayLength,
    AirQuality,
    UvIndex,
    Pm25,
    Pm10,
    Ozone,
    NitrogenDioxide,
    Moon,
    Pollen,
    Biowetter,
    FireDanger,
}

/// All data needed to render a tile's popup, captured at tile-build time.
#[derive(Clone)]
pub struct MetricDetail {
    pub kind: MetricKind,
    pub value: String,
    pub raw: Option<f64>,
    pub pressure: Option<Analysis>,
    pub pollen: Option<crate::pollen::PollenReport>,
    pub solar_wm2: Option<f64>,
    pub dwd_uv: Option<DwdUvReport>,
    pub uv_peak: Option<(u8, Option<String>)>,
    pub biowetter: Option<BiowetterReport>,
    pub fire_danger: Option<FireDangerReport>,
    pub settings: Option<Settings>,
}

struct Band {
    low: f64,
    low_inclusive: bool,
    high: Option<f64>,
    high_inclusive: bool,
    range: String,
    meaning: String,
    css: Option<String>,
}

impl Band {
    fn contains(&self, value: f64) -> bool {
        let above = if self.low_inclusive {
            value >= self.low
        } else {
            value > self.low
        };
        let below = match self.high {
            Some(high) if self.high_inclusive => value <= high,
            Some(high) => value < high,
            None => true,
        };
        above && below
    }
}

fn band(
    low: f64,
    low_inclusive: bool,
    high: Option<f64>,
    high_inclusive: bool,
    range: String,
    meaning: String,
    css: Option<String>,
) -> Band {
    Band {
        low,
        low_inclusive,
        high,
        high_inclusive,
        range,
        meaning,
        css,
    }
}

fn css(value: &str) -> Option<String> {
    Some(value.to_string())
}

pub fn show(parent: &adw::ApplicationWindow, detail: &MetricDetail, units: Units) {
    let title = kind_title(detail.kind);
    let win = adw::PreferencesDialog::builder().title(&title).build();
    win.set_search_enabled(false);
    win.set_content_width(460);
    win.set_content_height(580);
    win.set_size_request(320, 280);

    let page = adw::PreferencesPage::new();

    let current = adw::PreferencesGroup::new();
    current.set_title(&tr("Current value"));
    let row = action_row();
    // The value itself is the title: a wide suffix label squeezes the title
    // and subtitle into a one-letter column with long German phase names.
    row.set_title(&detail.value);
    row.set_subtitle(&assessment(detail, units));
    current.add(&row);
    if detail.kind == MetricKind::Sunshine {
        if let Some(wm2) = detail.solar_wm2 {
            let solar_row = action_row();
            solar_row.set_title(&format!("{} W/m²", units.number(wm2, 0)));
            solar_row.set_subtitle(&tr("Mean global solar irradiance (1 h)"));
            current.add(&solar_row);
        }
    }
    page.add(&current);

    if detail.kind == MetricKind::UvIndex {
        if let Some(uv_rep) = &detail.dwd_uv {
            if let Some(g) = dwd_uv_group(uv_rep, detail.uv_peak.as_ref().and_then(|(_, t)| t.as_deref()), units) {
                page.add(&g);
            }
        }
    }

    if detail.kind == MetricKind::Pollen {
        if let Some(report) = &detail.pollen {
            page.add(&pollen_group(report, detail.settings.as_ref()));
        }
    }

    if detail.kind == MetricKind::Biowetter {
        if let Some(report) = &detail.biowetter {
            for g in biowetter_groups(report, units.comma) {
                page.add(&g);
            }
        }
    }

    if detail.kind == MetricKind::FireDanger {
        if let Some(report) = &detail.fire_danger {
            page.add(&fire_danger_group(report, units));
        }
    }

    let meaning = adw::PreferencesGroup::new();
    meaning.set_title(&tr("What does it mean?"));
    meaning.add(&text_label(&description(detail.kind)));
    page.add(&meaning);

    let bands = scale_for(detail.kind, units);
    if !bands.is_empty() {
        let legend = adw::PreferencesGroup::new();
        legend.set_title(&tr("Colors and limits"));
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("boxed-list");
        for b in bands {
            let scale_row = action_row();
            scale_row.set_title(&b.range);
            scale_row.set_subtitle(&b.meaning);
            let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            swatch.add_css_class("metric-swatch");
            if let Some(class) = b.css {
                swatch.add_css_class(&class);
            } else {
                swatch.add_css_class("metric-swatch-neutral");
            }
            swatch.set_valign(gtk::Align::Center);
            scale_row.add_prefix(&swatch);
            list.append(&scale_row);
        }
        legend.add(&list);
        page.add(&legend);
    }

    let know = adw::PreferencesGroup::new();
    know.set_title(&tr("Good to know"));
    know.add(&text_label(&good_to_know(detail.kind)));
    page.add(&know);

    let source = adw::PreferencesGroup::new();
    source.set_title(&tr("Data source"));
    let source_row = action_row();
    source_row.set_title(&source_text(detail));
    source_row.set_activatable(false);
    source.add(&source_row);
    page.add(&source);

    win.add(&page);
    win.present(Some(parent));
}

/// Values contain comparison signs such as `<`, so ActionRow must not parse
/// its title and subtitle as Pango markup.
fn action_row() -> adw::ActionRow {
    adw::ActionRow::builder().use_markup(false).build()
}

pub(crate) fn text_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.set_margin_top(10);
    label.set_margin_bottom(10);
    label.set_margin_start(12);
    label.set_margin_end(12);
    label
}

/// One row per pollen type with today/tomorrow/day-after levels and personal filter checkbox.
fn pollen_group(report: &crate::pollen::PollenReport, settings: Option<&Settings>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("Pollen forecast"));
    let place = [report.region.as_str(), report.partregion.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut description = if report.last_update.is_empty() {
        place
    } else {
        format!(
            "{} · {}",
            place,
            tr_fmt("Updated {time}", &[("time", &report.last_update)]),
        )
    };
    if settings.is_some() {
        description.push('\n');
        description.push_str(&tr("Check your allergies to filter the dashboard tile, widget and notifications (leave unchecked for all types)."));
    }
    group.set_description(Some(&description));

    let active_keys = settings.map(|s| s.strv("pollen-filter")).unwrap_or_default();

    for (kind, series) in &report.series {
        let row = action_row();
        row.set_title(&kind.label());
        row.set_subtitle(&tr_fmt(
            "Today {today} · tomorrow {tomorrow} · day after {dayafter}",
            &[
                ("today", &pollen_level_text(series.today)),
                ("tomorrow", &pollen_level_text(series.tomorrow)),
                ("dayafter", &pollen_level_text(series.dayafter)),
            ],
        ));
        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        swatch.add_css_class("metric-swatch");
        match series.today.and_then(tint::pollen) {
            Some(class) => swatch.add_css_class(class),
            None => swatch.add_css_class("metric-swatch-neutral"),
        }
        swatch.set_valign(gtk::Align::Center);
        row.add_prefix(&swatch);

        if let Some(settings) = settings {
            let key = kind.as_key().to_string();
            let check = gtk::CheckButton::new();
            check.set_valign(gtk::Align::Center);
            check.set_active(active_keys.iter().any(|k| k == &key));
            check.set_tooltip_text(Some(&tr("Filter for this pollen type")));
            let s = settings.clone();
            check.connect_toggled(move |btn| {
                let mut cur = s.strv("pollen-filter");
                if btn.is_active() {
                    if !cur.contains(&key) {
                        cur.push(key.clone());
                    }
                } else {
                    cur.retain(|k| k != &key);
                }
                // Keep GSettings order canonical via PollenKind order.
                let ordered: Vec<String> = PollenKind::from_keys(&cur)
                    .into_iter()
                    .map(|k| k.as_key().to_string())
                    .collect();
                s.set_strv("pollen-filter", &ordered);
            });
            row.add_suffix(&check);
            row.set_activatable_widget(Some(&check));
        }

        group.add(&row);
    }
    group
}

fn dwd_uv_group(report: &DwdUvReport, peak_time: Option<&str>, units: Units) -> Option<adw::PreferencesGroup> {
    let today_date = chrono::Local::now().date_naive();
    let (today_val, tomorrow_val, dayafter_val) = report.for_date(today_date)?;

    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("DWD UV forecast"));
    let eff_day = report.effective_forecast_day(today_date);
    let desc = if eff_day.is_empty() {
        tr_fmt("Station {station}", &[("station", &report.station)])
    } else {
        tr_fmt(
            "Station {station} · Forecast {day}",
            &[("station", &report.station), ("day", &eff_day)],
        )
    };
    group.set_description(Some(&desc));

    let today_label = match peak_time {
        Some(t) if today_val > 0 => tr_fmt("Today (peak around {time})", &[("time", t)]),
        _ => tr("Today"),
    };
    let rows = [
        Some((today_label, today_val)),
        tomorrow_val.map(|v| (tr("Tomorrow"), v)),
        dayafter_val.map(|v| (tr("Day after tomorrow"), v)),
    ];
    for (label, val) in rows.into_iter().flatten() {
        let row = action_row();
        row.set_title(&label);
        let level = UvLevel::from_index(val as f64);
        row.set_subtitle(&format!("{} · {}", units.number(val as f64, 0), tr(level.key())));
        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        swatch.add_css_class("metric-swatch");
        swatch.add_css_class(tint::uv(level));
        swatch.set_valign(gtk::Align::Center);
        row.add_prefix(&swatch);
        group.add(&row);
    }
    Some(group)
}

fn biowetter_groups(report: &BiowetterReport, de: bool) -> Vec<adw::PreferencesGroup> {
    use chrono::Timelike;
    let now = chrono::Local::now();
    let today_date = now.date_naive();
    let mut groups = Vec::new();
    if let Some(today) = report.period_for(today_date, now.hour()) {
        let group = adw::PreferencesGroup::new();
        group.set_title(&tr("Today's effects"));
        group.set_description(Some(&format!(
            "{} · {} · {}",
            report.zone_name,
            today.display_label(today_date),
            report.last_update
        )));
        for eff in &today.effects {
            let row = action_row();
            row.set_title(&biowetter::short_effect_name(&eff.name));
            let val_text = if de || eff.name.contains("Thermische") {
                eff.raw_value.clone()
            } else {
                eff.level.label()
            };
            let sub_names: Vec<String> = eff
                .subeffects
                .iter()
                .filter(|s| s.level >= BioLevel::Low)
                .map(|s| s.name.clone())
                .collect();
            let sub = if sub_names.is_empty() {
                val_text
            } else {
                format!("{val_text} — {}", sub_names.join(", "))
            };
            row.set_subtitle(&sub);
            let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            swatch.add_css_class("metric-swatch");
            match tint::biowetter(eff.level) {
                Some(class) => swatch.add_css_class(class),
                None => swatch.add_css_class("metric-swatch-neutral"),
            }
            swatch.set_valign(gtk::Align::Center);
            row.add_prefix(&swatch);
            group.add(&row);
        }
        groups.push(group);

        if !today.recomms.is_empty() {
            let rec_group = adw::PreferencesGroup::new();
            rec_group.set_title(&tr("Recommendations"));
            for (name, val) in &today.recomms {
                let row = action_row();
                row.set_title(&biowetter::short_effect_name(name));
                row.set_subtitle(val);
                rec_group.add(&row);
            }
            groups.push(rec_group);
        }
    }

    let outlook = report.future_periods(today_date);
    if !outlook.is_empty() {
        let out_group = adw::PreferencesGroup::new();
        out_group.set_title(&tr("Outlook"));
        for p in outlook {
            let active: Vec<String> = p
                .effects
                .iter()
                .filter(|e| e.level >= BioLevel::Low)
                .map(|e| format!("{}: {}", biowetter::tile_effect_name(&e.name), e.level.label()))
                .collect();
            let row = action_row();
            row.set_title(&p.display_label(today_date));
            row.set_subtitle(&if active.is_empty() {
                tr("No significant hazards")
            } else {
                active.join(" · ")
            });
            out_group.add(&row);
        }
        groups.push(out_group);
    }
    groups
}

fn fire_danger_group(report: &FireDangerReport, units: Units) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("5-day forecast"));
    let dist = units.number(report.distance_km, 1);
    group.set_description(Some(&tr_fmt(
        "Station {station} ({dist} km) · {date}",
        &[
            ("station", &report.station_name),
            ("dist", &dist),
            ("date", &report.issued_date),
        ],
    )));

    let today = chrono::Local::now().date_naive();
    for day in &report.days {
        let parsed = chrono::NaiveDate::parse_from_str(&day.date, "%Y-%m-%d").ok();
        let label = match parsed {
            Some(d) if d == today => tr("Today"),
            Some(d) => super::weekday_short(chrono::Datelike::weekday(&d)),
            None => day.date.clone(),
        };
        let row = action_row();
        row.set_title(&label);
        row.set_subtitle(&format!("{} · {}", day.level, fire_danger::level_label(day.level)));
        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        swatch.add_css_class("metric-swatch");
        match tint::fire_danger(day.level) {
            Some(class) => swatch.add_css_class(class),
            None => swatch.add_css_class("metric-swatch-neutral"),
        }
        swatch.set_valign(gtk::Align::Center);
        row.add_prefix(&swatch);
        group.add(&row);
    }
    group
}

fn pollen_level_text(level: Option<crate::pollen::PollenLevel>) -> String {
    match level {
        Some(level) => level.label(),
        None => tr("No data").to_string(),
    }
}

fn kind_title(kind: MetricKind) -> String {
    tr(kind_title_key(kind))
}

fn kind_title_key(kind: MetricKind) -> &'static str {
    match kind {
        MetricKind::Wind => "Wind",
        MetricKind::Gusts => "Gusts",
        MetricKind::Pressure => "Pressure",
        MetricKind::Visibility => "Visibility",
        MetricKind::Humidity => "Humidity",
        MetricKind::DewPoint => "Dew point",
        MetricKind::CloudCover => "Cloud cover",
        MetricKind::Precipitation => "Precipitation (1 h)",
        MetricKind::Sunshine => "Sunshine (1 h)",
        MetricKind::Sunrise => "Sunrise",
        MetricKind::Sunset => "Sunset",
        MetricKind::DayLength => "Day length",
        MetricKind::AirQuality => "Air quality",
        MetricKind::UvIndex => "UV index",
        MetricKind::Pm25 => "PM2.5",
        MetricKind::Pm10 => "PM10",
        MetricKind::Ozone => "Ozone",
        MetricKind::NitrogenDioxide => "Nitrogen dioxide",
        MetricKind::Moon => "Moon",
        MetricKind::Pollen => "Pollen",
        MetricKind::Biowetter => "Bioweather",
        MetricKind::FireDanger => "Forest fire danger",
    }
}

fn description(kind: MetricKind) -> String {
    tr(match kind {
        MetricKind::Wind => {
            "Wind is the average movement of air near the ground over the past ten minutes. The direction names where the wind comes from: a westerly wind blows from west to east."
        }
        MetricKind::Gusts => {
            "Gusts are short-lived peaks in wind speed that can be much stronger than the average wind. The value is the strongest gust of the past ten minutes."
        }
        MetricKind::Pressure => {
            "Air pressure is the weight of the atmosphere at sea level. High and low describe relative pressure distributions, not two fixed values. The trend over about three hours shows whether pressure is rising, falling or almost steady."
        }
        MetricKind::Visibility => {
            "Visibility is the distance at which distant objects can still be clearly recognised. Fog, rain, snow and dust can reduce it."
        }
        MetricKind::Humidity => {
            "Relative humidity says how much water vapour the air holds compared with the maximum possible at its current temperature. Warm air can hold much more moisture than cold air."
        }
        MetricKind::DewPoint => {
            "The dew point is the temperature to which air must cool for its water vapour to condense. Unlike relative humidity, it directly reflects the absolute amount of moisture in the air."
        }
        MetricKind::CloudCover => {
            "Cloud cover is the proportion of the sky covered by clouds. It does not by itself say whether rain will fall."
        }
        MetricKind::Precipitation => {
            "Precipitation is the amount measured during the past 60 minutes, not a forecast for the next hour."
        }
        MetricKind::Sunshine => {
            "Sunshine is the number of minutes with direct sunlight during the past hour. Day length and UV intensity are separate values."
        }
        MetricKind::Sunrise => {
            "Sunrise is the local time at which the upper edge of the sun appears on the horizon. Times are calculated for the selected location."
        }
        MetricKind::Sunset => {
            "Sunset is the local time at which the upper edge of the sun disappears below the horizon. Times are calculated for the selected location."
        }
        MetricKind::DayLength => {
            "Day length is the time between sunrise and sunset. It changes with the season and depends on latitude; the gold intensity merely visualises this variation."
        }
        MetricKind::AirQuality => {
            "The European Air Quality Index summarises several pollutants into one value. Higher values mean worse air quality."
        }
        MetricKind::UvIndex => {
            "The UV index measures the strength of sunburn-effective ultraviolet radiation. Higher values require more protection; it is not the same as temperature or sunshine duration."
        }
        MetricKind::Pm25 => {
            "PM2.5 denotes fine particles with an aerodynamic diameter of up to 2.5 micrometres. They can penetrate deep into the respiratory tract; higher concentrations are less favourable."
        }
        MetricKind::Pm10 => {
            "PM10 denotes particles with an aerodynamic diameter of up to 10 micrometres, including dust and pollen-sized particles."
        }
        MetricKind::Ozone => {
            "Ground-level ozone is an air pollutant and should not be confused with the stratospheric ozone layer that protects us from UV radiation."
        }
        MetricKind::NitrogenDioxide => {
            "Nitrogen dioxide mainly forms during combustion, especially in road traffic. Higher concentrations indicate more polluted air."
        }
        MetricKind::Moon => {
            "The moon phase describes the shape of the illuminated part as seen from Earth. Its illumination is independent of cloud cover and therefore not the same as visibility."
        }
        MetricKind::Pollen => {
            "The DWD pollen hazard index combines the expected load for eight pollen types into seven levels, from no load to high load. It is an orientation, not a medical diagnosis."
        }
        MetricKind::Biowetter => {
            "The DWD bioweather forecast assesses how current weather changes may affect circulation, migraine, rheumatism and respiratory conditions."
        }
        MetricKind::FireDanger => {
            "The DWD Forest Fire Danger Index (WBI) estimates the meteorological fire risk in forests on a five-level scale from 1 (very low) to 5 (very high)."
        }
    })
}

fn good_to_know(kind: MetricKind) -> String {
    tr(match kind {
        MetricKind::Wind => {
            "The colour scale is a rough orientation for everyday wind speeds, not an official warning level."
        }
        MetricKind::Gusts => {
            "A high average wind speed is not required for strong gusts; short peaks can occur even in a moderate breeze."
        }
        MetricKind::Pressure => {
            "The regional classification is model-based and deliberately leaves uncertain transition situations uncoloured."
        }
        MetricKind::Visibility => {
            "A high value is generally favourable; the cause of poor visibility can vary greatly."
        }
        MetricKind::Humidity => {
            "The colour scale is a rough outdoor-comfort orientation. Indoor or health assessments need more context."
        }
        MetricKind::DewPoint => {
            "A high dew point can make heat feel more oppressive because sweat evaporates more slowly."
        }
        MetricKind::CloudCover => {
            "A completely overcast sky can be dry, while rain can also occur where there are gaps in the clouds."
        }
        MetricKind::Precipitation => {
            "A short heavy shower can produce more water in one hour than steady light rain over a whole day."
        }
        MetricKind::Sunshine => {
            "Even without sunshine, UV radiation can be strong enough to require protection."
        }
        MetricKind::Sunrise => {
            "Atmospheric refraction and the local horizon can shift the visible time slightly."
        }
        MetricKind::Sunset => {
            "Atmospheric refraction and the local horizon can shift the visible time slightly."
        }
        MetricKind::DayLength => {
            "Short and long days are a natural seasonal effect, not a quality rating."
        }
        MetricKind::AirQuality => {
            "Individual pollutants can differ from the overall index; the separate pollutant tiles show more detail."
        }
        MetricKind::UvIndex => {
            "UV can be high even when it is cool or partly cloudy. Shade does not replace sun protection."
        }
        MetricKind::Pm25 => {
            "The colour bands are a simplified app scale, not a complete official EEA pollutant table."
        }
        MetricKind::Pm10 => {
            "The colour bands are a simplified app scale, not a complete official EEA pollutant table."
        }
        MetricKind::Ozone => {
            "Ozone levels often peak on sunny afternoons because sunlight drives their formation."
        }
        MetricKind::NitrogenDioxide => {
            "Concentrations are usually higher near busy roads than in open countryside."
        }
        MetricKind::Moon => {
            "A full moon can be hidden by clouds, while a thin crescent is easy to see in a clear sky."
        }
        MetricKind::Pollen => {
            "Allergies vary by person and by pollen type; a low overall load can still matter for a specific allergy."
        }
        MetricKind::Biowetter => {
            "Weather sensitivity varies from person to person; the forecast is a general medical-meteorological orientation rather than medical advice."
        }
        MetricKind::FireDanger => {
            "Local forestry authorities issue official bans and warnings; always follow local signs and rules in forests."
        }
    })
}

fn source_text(detail: &MetricDetail) -> String {
    match detail.kind {
        MetricKind::Pressure => {
            tr("DWD via Bright Sky; regional analysis: DWD ICON via Open-Meteo")
        }
        MetricKind::UvIndex => {
            if detail.dwd_uv.is_some() {
                tr("Deutscher Wetterdienst (DWD); hourly curve: Open-Meteo (CAMS)")
            } else {
                "Open-Meteo (CAMS)".to_string()
            }
        }
        MetricKind::AirQuality
        | MetricKind::Pm25
        | MetricKind::Pm10
        | MetricKind::Ozone
        | MetricKind::NitrogenDioxide => "Open-Meteo (CAMS)".to_string(),
        MetricKind::Sunrise | MetricKind::Sunset | MetricKind::DayLength | MetricKind::Moon => {
            "sunrise-sunset.org".to_string()
        }
        MetricKind::Pollen | MetricKind::Biowetter | MetricKind::FireDanger => {
            tr("Deutscher Wetterdienst (DWD)")
        }
        _ => tr("DWD via Bright Sky"),
    }
}

fn assessment(detail: &MetricDetail, units: Units) -> String {
    if detail.kind == MetricKind::Pressure {
        return pressure_assessment(detail.pressure.as_ref(), units);
    }
    if detail.kind == MetricKind::Moon {
        return tr(
            "The illuminated fraction describes the phase, but not whether the moon is visible through clouds.",
        );
    }
    if matches!(detail.kind, MetricKind::Sunrise | MetricKind::Sunset) {
        return tr_fmt("The calculated time is {value}.", &[("value", &detail.value)]);
    }
    let Some(raw) = detail.raw else {
        return tr_fmt("The current value is {value}.", &[("value", &detail.value)]);
    };
    if detail.kind == MetricKind::CloudCover {
        let meaning = match raw {
            v if v < 20.0 => tr("almost cloudless"),
            v if v < 40.0 => tr("mostly clear"),
            v if v < 60.0 => tr("partly cloudy"),
            v if v < 80.0 => tr("mostly cloudy"),
            _ => tr("completely overcast"),
        };
        return tr_fmt(
            "The sky is {meaning} with {value} cloud cover.",
            &[("meaning", &meaning), ("value", &detail.value)],
        );
    }
    let bands = scale_for(detail.kind, units);
    if let Some(b) = bands.iter().find(|b| b.contains(raw)) {
        return tr_fmt(
            "The current value falls in the range {range}: {meaning}.",
            &[("range", &b.range), ("meaning", &b.meaning)],
        );
    }
    tr_fmt("The current value is {value}.", &[("value", &detail.value)])
}

fn pressure_assessment(analysis: Option<&Analysis>, units: Units) -> String {
    let Some(analysis) = analysis else {
        return tr(
            "No regional pressure analysis is available right now. The value above is the current measured pressure.",
        );
    };
    let trend = pressure_trend_sentence(analysis, units);
    let head = match analysis.influence {
        Influence::High => tr("High-pressure influence."),
        Influence::Low => tr("Low-pressure influence."),
        Influence::Neutral => {
            tr("The regional pressure field is not clearly assignable to a high or a low.")
        }
    };
    let offset = analysis
        .regional_offset
        .map(|delta| {
            let key = if delta < 0.0 {
                "The location is {delta} below the regional median."
            } else {
                "The location is {delta} above the regional median."
            };
            tr_fmt(key, &[("delta", &units.pressure_magnitude(delta))])
        })
        .unwrap_or_default();
    [head, offset, trend]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn pressure_trend_sentence(analysis: &Analysis, units: Units) -> String {
    match (analysis.trend, analysis.trend_delta) {
        (Trend::Rising, Some(delta)) => tr_fmt(
            "The pressure has risen by {delta} over about three hours.",
            &[("delta", &units.pressure_magnitude(delta))],
        ),
        (Trend::Falling, Some(delta)) => tr_fmt(
            "The pressure has fallen by {delta} over about three hours.",
            &[("delta", &units.pressure_magnitude(delta))],
        ),
        (Trend::Steady, _) => tr("The pressure has changed very little over about three hours."),
        _ => tr("The pressure trend is currently unavailable."),
    }
}

fn scale_for(kind: MetricKind, units: Units) -> Vec<Band> {
    match kind {
        MetricKind::Wind => wind_scale(units, false),
        MetricKind::Gusts => wind_scale(units, true),
        MetricKind::Pressure => pressure_scale(),
        MetricKind::Visibility => visibility_scale(units),
        MetricKind::Humidity => humidity_scale(units),
        MetricKind::DewPoint => dew_point_scale(units),
        MetricKind::CloudCover => cloud_scale(),
        MetricKind::Precipitation => precipitation_scale(units),
        MetricKind::Sunshine => sunshine_scale(units),
        MetricKind::DayLength => day_length_scale(),
        MetricKind::AirQuality => aqi_scale(units),
        MetricKind::UvIndex => uv_scale(units),
        MetricKind::Pm25 => pollutant_scale(&tint::PM2_5_LIMITS, units),
        MetricKind::Pm10 => pollutant_scale(&tint::PM10_LIMITS, units),
        MetricKind::Ozone => pollutant_scale(&tint::OZONE_LIMITS, units),
        MetricKind::NitrogenDioxide => pollutant_scale(&tint::NITROGEN_DIOXIDE_LIMITS, units),
        MetricKind::FireDanger => fire_danger_scale(),
        MetricKind::Sunrise | MetricKind::Sunset | MetricKind::Moon | MetricKind::Pollen | MetricKind::Biowetter => Vec::new(),
    }
}

fn fire_danger_scale() -> Vec<Band> {
    vec![
        band(f64::NEG_INFINITY, true, Some(2.0), false, "1".into(), tr("Very low"), None),
        band(2.0, true, Some(3.0), false, "2".into(), tr("Low"), None),
        band(3.0, true, Some(4.0), false, "3".into(), tr("Moderate"), css(YELLOW)),
        band(4.0, true, Some(5.0), false, "4".into(), tr("High"), css(ORANGE)),
        band(5.0, true, None, false, "5".into(), tr("Very high"), css(RED)),
    ]
}

fn wind_scale(units: Units, gusts: bool) -> Vec<Band> {
    let limits = tint::WIND_LIMITS;
    let values: Vec<String> = limits.iter().map(|v| wind_limit(units, *v)).collect();
    let meanings = if gusts {
        [
            "little gusts",
            "fresh gusts",
            "strong gusts",
            "very strong gusts",
        ]
    } else {
        [
            "little wind",
            "fresh wind",
            "strong wind",
            "very strong wind",
        ]
    };
    let colors = [GREEN, YELLOW, ORANGE, RED];
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(limits[0]),
            false,
            format!("< {}", values[0]),
            tr(meanings[0]),
            css(colors[0]),
        ),
        band(
            limits[0],
            true,
            Some(limits[1]),
            false,
            format!("{} – < {}", values[0], values[1]),
            tr(meanings[1]),
            css(colors[1]),
        ),
        band(
            limits[1],
            true,
            Some(limits[2]),
            false,
            format!("{} – < {}", values[1], values[2]),
            tr(meanings[2]),
            css(colors[2]),
        ),
        band(
            limits[2],
            true,
            None,
            false,
            format!("≥ {}", values[2]),
            tr(meanings[3]),
            css(colors[3]),
        ),
    ]
}

fn wind_limit(units: Units, value: f64) -> String {
    let shown = units.wind(value);
    if units.wind == WindUnit::Bft {
        format!("{shown} ({} km/h)", units.number(value, 1))
    } else {
        shown
    }
}

fn pressure_scale() -> Vec<Band> {
    vec![
        band(
            f64::NAN,
            true,
            None,
            false,
            tr("Blue"),
            tr("High-pressure influence"),
            css(BLUE),
        ),
        band(
            f64::NAN,
            true,
            None,
            false,
            tr("Red"),
            tr("Low-pressure influence"),
            css(RED),
        ),
        band(
            f64::NAN,
            true,
            None,
            false,
            tr("No tint"),
            tr("Transitional or uncertain pressure situation"),
            None,
        ),
    ]
}

fn visibility_scale(units: Units) -> Vec<Band> {
    let l = tint::VISIBILITY_LIMITS;
    let v: Vec<String> = l.iter().map(|x| units.visibility(*x)).collect();
    vec![
        band(
            l[0],
            true,
            None,
            false,
            format!("≥ {}", v[0]),
            tr("excellent visibility"),
            css(GREEN),
        ),
        band(
            l[1],
            true,
            Some(l[0]),
            false,
            format!("{} – < {}", v[1], v[0]),
            tr("good visibility"),
            css(YELLOW),
        ),
        band(
            l[2],
            true,
            Some(l[1]),
            false,
            format!("{} – < {}", v[2], v[1]),
            tr("limited visibility"),
            css(ORANGE),
        ),
        band(
            f64::NEG_INFINITY,
            true,
            Some(l[2]),
            false,
            format!("< {}", v[2]),
            tr("poor visibility"),
            css(RED),
        ),
    ]
}

fn humidity_scale(units: Units) -> Vec<Band> {
    let comfort = tint::HUMIDITY_COMFORT;
    let bounds = tint::HUMIDITY_BOUNDS;
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(bounds[0]),
            false,
            format!("< {} %", units.number(bounds[0], 0)),
            tr("very dry"),
            css(ORANGE),
        ),
        band(
            bounds[0],
            true,
            Some(comfort[0]),
            false,
            format!(
                "{} – < {} %",
                units.number(bounds[0], 0),
                units.number(comfort[0], 0)
            ),
            tr("rather dry"),
            css(YELLOW),
        ),
        band(
            comfort[0],
            true,
            Some(comfort[1]),
            true,
            format!(
                "{} – {} %",
                units.number(comfort[0], 0),
                units.number(comfort[1], 0)
            ),
            tr("usually comfortable"),
            css(GREEN),
        ),
        band(
            comfort[1],
            false,
            Some(bounds[1]),
            true,
            format!(
                "> {} – {} %",
                units.number(comfort[1], 0),
                units.number(bounds[1], 0)
            ),
            tr("rather humid"),
            css(YELLOW),
        ),
        band(
            bounds[1],
            false,
            None,
            false,
            format!("> {} %", units.number(bounds[1], 0)),
            tr("very humid"),
            css(ORANGE),
        ),
    ]
}

fn dew_point_scale(units: Units) -> Vec<Band> {
    let l = tint::DEW_POINT_LIMITS;
    let v: Vec<String> = l.iter().map(|x| units.temperature(*x)).collect();
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(l[0]),
            false,
            format!("< {}", v[0]),
            tr("rather dry"),
            css(BLUE),
        ),
        band(
            l[0],
            true,
            Some(l[1]),
            false,
            format!("{} – < {}", v[0], v[1]),
            tr("usually comfortable"),
            css(GREEN),
        ),
        band(
            l[1],
            true,
            Some(l[2]),
            false,
            format!("{} – < {}", v[1], v[2]),
            tr("increasingly humid"),
            css(YELLOW),
        ),
        band(
            l[2],
            true,
            Some(l[3]),
            false,
            format!("{} – < {}", v[2], v[3]),
            tr("often muggy"),
            css(ORANGE),
        ),
        band(
            l[3],
            true,
            None,
            false,
            format!("≥ {}", v[3]),
            tr("very muggy"),
            css(RED),
        ),
    ]
}

fn cloud_scale() -> Vec<Band> {
    vec![band(
        0.0,
        true,
        Some(100.0),
        true,
        "0 % – 100 %".to_string(),
        tr("cloudless light grey to overcast dark grey, with a continuous transition"),
        css("cloud-scale"),
    )]
}

fn precipitation_scale(units: Units) -> Vec<Band> {
    let l = tint::PRECIPITATION_LIMITS;
    let v: Vec<String> = l.iter().map(|x| units.precip(*x)).collect();
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(0.0),
            true,
            format!("0 {}", units.precip(0.0).split(' ').nth(1).unwrap_or("mm")),
            tr("dry"),
            None,
        ),
        band(
            0.0,
            false,
            Some(l[0]),
            false,
            format!("> 0 – < {}", v[0]),
            tr("light precipitation"),
            css("tint-blue-1"),
        ),
        band(
            l[0],
            true,
            Some(l[1]),
            false,
            format!("{} – < {}", v[0], v[1]),
            tr("moderate precipitation"),
            css("tint-blue-2"),
        ),
        band(
            l[1],
            true,
            None,
            false,
            format!("≥ {}", v[1]),
            tr("heavy precipitation"),
            css("tint-blue-3"),
        ),
    ]
}

fn sunshine_scale(units: Units) -> Vec<Band> {
    let l = tint::SUNSHINE_LIMITS;
    let v: Vec<String> = l.iter().map(|x| units.minutes(*x)).collect();
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(0.0),
            true,
            format!(
                "0 {}",
                units.minutes(0.0).split(' ').nth(1).unwrap_or("min")
            ),
            tr("no sunshine"),
            None,
        ),
        band(
            0.0,
            false,
            Some(l[0]),
            false,
            format!("> 0 – < {}", v[0]),
            tr("little sunshine"),
            css("tint-gold-1"),
        ),
        band(
            l[0],
            true,
            Some(l[1]),
            false,
            format!("{} – < {}", v[0], v[1]),
            tr("some sunshine"),
            css("tint-gold-2"),
        ),
        band(
            l[1],
            true,
            None,
            false,
            format!("≥ {}", v[1]),
            tr("much sunshine"),
            css("tint-gold-3"),
        ),
    ]
}

fn day_length_scale() -> Vec<Band> {
    let l = tint::DAYLIGHT_LIMITS;
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(l[0]),
            false,
            tr_fmt("< {hours} h", &[("hours", &(l[0] / 3600.0).to_string())]),
            tr("short day"),
            css("tint-gold-1"),
        ),
        band(
            l[0],
            true,
            Some(l[1]),
            false,
            tr_fmt(
                "{from} – < {to} h",
                &[
                    ("from", &(l[0] / 3600.0).to_string()),
                    ("to", &(l[1] / 3600.0).to_string()),
                ],
            ),
            tr("medium-length day"),
            css("tint-gold-2"),
        ),
        band(
            l[1],
            true,
            None,
            false,
            tr_fmt("≥ {hours} h", &[("hours", &(l[1] / 3600.0).to_string())]),
            tr("long day"),
            css("tint-gold-3"),
        ),
    ]
}

fn aqi_scale(units: Units) -> Vec<Band> {
    let levels = [
        AqiLevel::Good,
        AqiLevel::Fair,
        AqiLevel::Moderate,
        AqiLevel::Poor,
        AqiLevel::VeryPoor,
        AqiLevel::ExtremelyPoor,
    ];
    let mut out = Vec::with_capacity(levels.len());
    let mut low = 0.0;
    let mut low_inclusive = true;
    for (i, level) in levels.iter().enumerate() {
        let high = AQI_BOUNDS.get(i).copied();
        let high_inclusive = high.is_some();
        let range = if i == 0 {
            format!("0 – ≤ {}", units.number(AQI_BOUNDS[0], 0))
        } else if let Some(high) = high {
            format!("> {} – ≤ {}", units.number(low, 0), units.number(high, 0))
        } else {
            format!("> {}", units.number(low, 0))
        };
        out.push(band(
            if i == 0 { f64::NEG_INFINITY } else { low },
            low_inclusive,
            high,
            high_inclusive,
            range,
            tr(level.key()),
            css(tint::aqi(*level)),
        ));
        if let Some(high) = high {
            low = high;
            low_inclusive = false;
        }
    }
    out
}

fn uv_scale(units: Units) -> Vec<Band> {
    let levels = [
        UvLevel::Low,
        UvLevel::Moderate,
        UvLevel::High,
        UvLevel::VeryHigh,
        UvLevel::Extreme,
    ];
    let mut out = Vec::with_capacity(levels.len());
    let mut low = 0.0;
    for (i, level) in levels.iter().enumerate() {
        let high = UV_BOUNDS.get(i).copied();
        let range = match high {
            Some(high) if i == 0 => format!("< {}", units.number(high, 0)),
            Some(high) => format!("{} – < {}", units.number(low, 0), units.number(high, 0)),
            None => format!("≥ {}", units.number(low, 0)),
        };
        let color = tint::uv(*level);
        let band_low = if i == 0 { f64::NEG_INFINITY } else { low };
        // Every band is [low, high): the label "3 – < 6" includes 3.
        out.push(band(
            band_low,
            true,
            high,
            false,
            range,
            tr(level.key()),
            css(color),
        ));
        if let Some(high) = high {
            low = high;
        }
    }
    out
}

fn pollutant_scale(limits: &[f64; 4], units: Units) -> Vec<Band> {
    let meanings = [
        "low pollution",
        "moderate pollution",
        "high pollution",
        "very high pollution",
        "extremely high pollution",
    ];
    let colors = [GREEN, YELLOW, ORANGE, RED, VIOLET];
    let v: Vec<String> = limits.iter().map(|x| units.concentration(*x)).collect();
    let mut out = vec![band(
        f64::NEG_INFINITY,
        true,
        Some(limits[0]),
        false,
        format!("< {}", v[0]),
        tr(meanings[0]),
        css(colors[0]),
    )];
    for i in 1..limits.len() {
        out.push(band(
            limits[i - 1],
            true,
            Some(limits[i]),
            false,
            format!("{} – < {}", v[i - 1], v[i]),
            tr(meanings[i]),
            css(colors[i]),
        ));
    }
    out.push(band(
        limits[3],
        true,
        None,
        false,
        format!("≥ {}", v[3]),
        tr(meanings[4]),
        css(colors[4]),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units() -> Units {
        Units {
            temp: crate::units::TempUnit::C,
            wind: WindUnit::Kmh,
            pressure: crate::units::PressureUnit::Hpa,
            precip: crate::units::PrecipUnit::Mm,
            vis: crate::units::VisUnit::M,
            comma: false,
            clock_12h: false,
        }
    }

    #[test]
    fn each_numeric_scale_has_exactly_one_band() {
        let u = units();
        for kind in [
            MetricKind::Wind,
            MetricKind::Gusts,
            MetricKind::Visibility,
            MetricKind::Humidity,
            MetricKind::DewPoint,
            MetricKind::Precipitation,
            MetricKind::Sunshine,
            MetricKind::DayLength,
            MetricKind::AirQuality,
            MetricKind::UvIndex,
            MetricKind::Pm25,
            MetricKind::Pm10,
            MetricKind::Ozone,
            MetricKind::NitrogenDioxide,
            MetricKind::FireDanger,
        ] {
            let bands = scale_for(kind, u);
            // The limits themselves are where a band edge slips: every one must
            // belong to exactly one band, and so must the values just around it.
            let limits = tint::WIND_LIMITS.iter()
                .chain(&tint::VISIBILITY_LIMITS)
                .chain(&tint::HUMIDITY_COMFORT)
                .chain(&tint::HUMIDITY_BOUNDS)
                .chain(&tint::DEW_POINT_LIMITS)
                .chain(&tint::DAYLIGHT_LIMITS)
                .chain(&tint::PRECIPITATION_LIMITS)
                .chain(&tint::SUNSHINE_LIMITS)
                .chain(&tint::PM2_5_LIMITS)
                .chain(&tint::PM10_LIMITS)
                .chain(&tint::OZONE_LIMITS)
                .chain(&tint::NITROGEN_DIOXIDE_LIMITS)
                .chain(&UV_BOUNDS)
                .chain(&AQI_BOUNDS);
            let values = limits
                .flat_map(|limit| [limit - 0.01, *limit, limit + 0.01])
                .chain([
                    -10.0, 0.0, 0.5, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 50.0, 70.0, 80.0, 99.0,
                    100.0, 250.0, 36_000.0, 50_000.0,
                ]);
            for value in values {
                let matches = bands.iter().filter(|b| b.contains(value)).count();
                assert_eq!(
                    matches, 1,
                    "expected one band in {kind:?} at {value}, got {matches}"
                );
            }
        }
    }

    #[test]
    fn rounded_uv_values_on_a_band_edge_get_their_band() {
        // The tile rounds UV before it picks the band, so 3, 6, 8 and 11 occur.
        let bands = scale_for(MetricKind::UvIndex, units());
        for (value, level) in [
            (2.0, UvLevel::Low), (3.0, UvLevel::Moderate), (5.0, UvLevel::Moderate),
            (6.0, UvLevel::High), (8.0, UvLevel::VeryHigh), (11.0, UvLevel::Extreme),
        ] {
            let band = bands.iter().find(|b| b.contains(value)).expect("a band");
            assert_eq!(band.meaning, tr(level.key()), "UV {value}");
        }
    }

    #[test]
    fn bft_legend_also_shows_kmh() {
        let mut u = units();
        u.wind = WindUnit::Bft;
        let bands = wind_scale(u, false);
        assert!(bands[0].range.contains("km/h"));
    }

    #[test]
    fn cloud_legend_is_continuous() {
        let bands = cloud_scale();
        assert_eq!(bands.len(), 1);
        assert!(bands[0].contains(0.0));
        assert!(bands[0].contains(100.0));
    }

    #[test]
    fn cloud_assessment_uses_the_actual_cover() {
        let detail = MetricDetail {
            kind: MetricKind::CloudCover,
            value: "88 %".into(),
            raw: Some(88.0),
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak: None,
            biowetter: None,
            fire_danger: None,
            settings: None,
        };
        let text = assessment(&detail, units());
        assert!(text.contains("overcast"), "{text}");
        assert!(text.contains("88 %"), "{text}");
    }
}
