//! Educational detail dialogs for the dashboard metric tiles.
//!
//! `CurrentSection` builds a `MetricDetail` snapshot when creating each tile;
//! clicking a tile passes that snapshot here to render the current value, extra
//! provider-specific sections, the color scale behind the tint and explanatory
//! text. Thresholds come from `crate::ui::tint` so tile colors and legend bands
//! cannot drift apart.

use super::tint::{self, BLUE, GREEN, ORANGE, RED, VIOLET, YELLOW};
use crate::air::{AQI_BOUNDS, AirCurrent, AqiLevel, UV_BOUNDS, UvLevel};
use crate::api;
use crate::avalanche::{self, AvalancheReport};
use crate::biowetter::{self, BioLevel, BiowetterReport};
use crate::fire_danger::{self, FireDangerReport};
use crate::flood::FloodReport;
use crate::i18n::{tr, tr_fmt};
use crate::pollen::PollenKind;
use crate::pressure::{Analysis, Influence, Trend};
use crate::settings::Settings;
use crate::sun::SunResponse;
use crate::units::{Units, WindUnit};
use crate::uv::DwdUvReport;
use adw::prelude::*;

pub use regenschirm_core::viewmodel::{
    aqhi_description, description_for_with_source, good_to_know_for, MetricKind,
};

/// All data needed to render a tile's popup, captured at tile-build time.
#[derive(Clone)]
pub struct MetricDetail {
    pub kind: MetricKind,
    pub value: String,
    pub raw: Option<f64>,
    pub gusts: Option<f64>,
    pub dew_point: Option<f64>,
    pub sun: Option<SunResponse>,
    pub air: Option<AirCurrent>,
    pub air_source: Option<String>,
    pub pressure: Option<Analysis>,
    pub pollen: Option<crate::pollen::PollenReport>,
    pub solar_wm2: Option<f64>,
    pub dwd_uv: Option<DwdUvReport>,
    pub uv_peak_time: Option<String>,
    pub biowetter: Option<BiowetterReport>,
    pub fire_danger: Option<FireDangerReport>,
    pub flood: Option<FloodReport>,
    pub aurora: Option<regenschirm_core::aurora::AuroraReport>,
    pub avalanche: Option<AvalancheReport>,
    pub place_today: Option<chrono::NaiveDate>,
    pub provider: Option<regenschirm_core::provider::ProviderId>,
    pub settings: Option<Settings>,
}

/// One range in an explanation legend. Edges use explicit inclusivity because
/// some scales are [low, high) and others include the upper bound; tests assert
/// every value falls in exactly one band.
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

/// Present the detail dialog for one metric. Everything shown comes from
/// `detail`; no network access happens here.
pub fn show(parent: &adw::ApplicationWindow, detail: &MetricDetail, units: Units) {
    let title = if detail.kind == MetricKind::Avalanche
        && detail.avalanche.as_ref().is_some_and(|r| r.is_landslide_only())
    {
        tr("Landslide")
    } else {
        detail.kind.title()
    };
    let win = adw::PreferencesDialog::builder().title(&title).build();
    win.set_search_enabled(false);
    win.set_content_width(460);
    win.set_content_height(580);
    win.set_size_request(320, 280);

    let page = adw::PreferencesPage::new();

    let current = adw::PreferencesGroup::new();
    current.set_title(&tr("Current value"));
    if let Some(settings) = &detail.settings {
        current.add(&pin_action_row(detail.kind, settings));
    }
    if detail.kind == MetricKind::Sun {
        if let Some(sun) = &detail.sun {
            if let Some(sr) = sun.sunrise.as_deref().and_then(api::parse_ts) {
                let r = action_row();
                r.set_title(&units.clock(&sr));
                r.set_subtitle(&tr("Sunrise"));
                current.add(&r);
            }
            if let Some(ss) = sun.sunset.as_deref().and_then(api::parse_ts) {
                let r = action_row();
                r.set_title(&units.clock(&ss));
                r.set_subtitle(&tr("Sunset"));
                current.add(&r);
            }
            if let Some(secs) = sun.day_length {
                let r = action_row();
                r.set_title(&tr_fmt("{hours} h {minutes} min", &[
                    ("hours", &(secs / 3600).to_string()),
                    ("minutes", &((secs % 3600) / 60).to_string()),
                ]));
                r.set_subtitle(&tr("Day length"));
                current.add(&r);
            }
        }
    } else {
        let row = action_row();
        // The value itself is the title: a wide suffix label squeezes the title
        // and subtitle into a one-letter column with long German phase names.
        row.set_title(&detail.value);
        row.set_subtitle(&assessment(detail, units));
        current.add(&row);
        if detail.kind == MetricKind::Wind {
            if let Some(gust) = detail.gusts {
                let gust_row = action_row();
                gust_row.set_title(&units.wind(gust));
                let bands = wind_scale(units, true);
                let note = bands
                    .iter()
                    .find(|b| b.contains(gust))
                    .map(|b| format!("{} · {}", tr("Gusts"), b.meaning))
                    .unwrap_or_else(|| tr("Gusts"));
                gust_row.set_subtitle(&note);
                if let Some(class) = tint::wind(gust) {
                    let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    swatch.add_css_class("metric-swatch");
                    swatch.add_css_class(class);
                    swatch.set_valign(gtk::Align::Center);
                    gust_row.add_prefix(&swatch);
                }
                current.add(&gust_row);
            }
        }
        if detail.kind == MetricKind::Humidity {
            if let Some(dp) = detail.dew_point {
                let dp_row = action_row();
                dp_row.set_title(&units.temperature(dp));
                let bands = dew_point_scale(units);
                let note = bands
                    .iter()
                    .find(|b| b.contains(dp))
                    .map(|b| format!("{} · {}", tr("Dew point"), b.meaning))
                    .unwrap_or_else(|| tr("Dew point"));
                dp_row.set_subtitle(&note);
                if let Some(class) = tint::dew_point(dp) {
                    let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    swatch.add_css_class("metric-swatch");
                    swatch.add_css_class(class);
                    swatch.set_valign(gtk::Align::Center);
                    dp_row.add_prefix(&swatch);
                }
                current.add(&dp_row);
            }
        }
        if detail.kind == MetricKind::Sunshine {
            if let Some(wm2) = detail.solar_wm2 {
                let solar_row = action_row();
                solar_row.set_title(&format!("{} W/m²", units.number(wm2, 0)));
                solar_row.set_subtitle(&tr("Mean global solar irradiance (1 h)"));
                current.add(&solar_row);
            }
        }
        if detail.kind == MetricKind::AirQuality
            && let Some(air) = &detail.air
            && air.aqhi.is_some()
            && let Some(station) = air.aqhi_station.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let station_row = action_row();
            station_row.set_title(station);
            station_row.set_subtitle(&tr("Station"));
            current.add(&station_row);
        }
        if detail.kind == MetricKind::FireDanger
            && let Some(report) = &detail.fire_danger
            && let Some(fires) = &report.nearby_fires
            && fires.count > 0
        {
            let dist = units.number(fires.nearest_km, 0);
            let fire_row = action_row();
            fire_row.set_title(&tr_fmt(
                "{count} within {radius} km (nearest {dist} km)",
                &[
                    ("count", &fires.count.to_string()),
                    ("radius", &fires.radius_km.to_string()),
                    ("dist", &dist),
                ],
            ));
            fire_row.set_subtitle(&tr("Active wildfire hotspots"));
            current.add(&fire_row);
        }
    }
    page.add(&current);

    if detail.kind == MetricKind::AirQuality {
        if let Some(air) = &detail.air {
            if let Some(g) = pollutants_group(air, units) {
                page.add(&g);
            }
        }
    }

    if detail.kind == MetricKind::UvIndex {
        if let Some(uv_rep) = &detail.dwd_uv {
            if let Some(g) = dwd_uv_group(uv_rep, detail.uv_peak_time.as_deref(), units) {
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
            for g in biowetter_groups(report, regenschirm_core::i18n::lang().is_german()) {
                page.add(&g);
            }
        }
    }

    if detail.kind == MetricKind::FireDanger {
        if let Some(report) = &detail.fire_danger {
            let grass = report.grassland.as_deref().filter(|g| !g.days.is_empty());
            let today = detail
                .place_today
                .unwrap_or_else(|| chrono::Local::now().date_naive());
            if !report.days.is_empty() {
                let title = if grass.is_some() {
                    tr("Woodland (WBI)")
                } else {
                    tr("5-day forecast")
                };
                page.add(&fire_danger_group(report, &title, units, today));
            }
            if let Some(grass) = grass {
                page.add(&fire_danger_group(grass, &tr("Grassland (GLFI)"), units, today));
            }
        }
    }

    if detail.kind == MetricKind::Flood {
        if let Some(report) = &detail.flood {
            page.add(&flood_group(report, units));
        }
    }

    if detail.kind == MetricKind::Avalanche {
        if let Some(AvalancheReport::Detailed(detailed)) = &detail.avalanche {
            if let Some(av) = &detailed.avalanche {
                for group in avalanche_groups(av, parent) {
                    page.add(&group);
                }
            }
            if let Some(ls) = &detailed.landslide {
                for group in landslide_groups(ls, parent) {
                    page.add(&group);
                }
            }
        }
    }

    if detail.kind == MetricKind::Aurora {
        if let Some(report) = &detail.aurora {
            page.add(&aurora_group(report, units));
        }
    }

    let meaning = adw::PreferencesGroup::new();
    meaning.set_title(&tr("What does it mean?"));
    let description = if detail.kind == MetricKind::AirQuality
        && detail.air.as_ref().is_some_and(|air| air.aqhi.is_some())
    {
        aqhi_description()
    } else {
        description_for_with_source(
            detail.kind,
            detail.provider,
            detail.pollen.as_ref().and_then(|p| p.source.as_deref()),
        )
    };
    meaning.add(&text_label(&description));
    page.add(&meaning);

    let bands = if detail.kind == MetricKind::Avalanche
        && detail.avalanche.as_ref().is_some_and(|r| r.is_landslide_only())
    {
        landslide_scale()
    } else {
        scale_for_detail(detail, units)
    };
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
    know.add(&text_label(&good_to_know_for(detail.kind, detail.provider)));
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

/// Pin/unpin this metric right from its detail dialog.
fn pin_action_row(kind: MetricKind, settings: &Settings) -> adw::ActionRow {
    let settings = settings.clone();
    let row = action_row();
    let pinned_now = settings
        .strv("pinned-tiles")
        .iter()
        .any(|k| k == kind.as_key());
    row.set_title(&tr(if pinned_now { "Pinned" } else { "Pin to the top" }));

    let pin = gtk::ToggleButton::new();
    pin.set_icon_name("view-pin-symbolic");
    pin.add_css_class("flat");
    pin.set_valign(gtk::Align::Center);
    pin.set_active(pinned_now);
    if pinned_now {
        pin.add_css_class("suggested-action");
    }
    pin.update_property(&[gtk::accessible::Property::Label(&tr("Pin to the top"))]);
    row.add_suffix(&pin);

    let weak_row = row.downgrade();
    pin.connect_toggled(move |btn| {
        let mut app = settings.app_settings();
        app.toggle_tile_pin(kind.as_key());
        settings.set_strv("pinned-tiles", &app.pinned_tiles);
        if btn.is_active() {
            btn.add_css_class("suggested-action");
        } else {
            btn.remove_css_class("suggested-action");
        }
        if let Some(row) = weak_row.upgrade() {
            row.set_title(&tr(if btn.is_active() { "Pinned" } else { "Pin to the top" }));
        }
    });
    row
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
    group.set_description(Some(&glib::markup_escape_text(&description)));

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
    group.set_description(Some(&glib::markup_escape_text(&desc)));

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
        group.set_description(Some(&glib::markup_escape_text(&format!(
            "{} · {} · {}",
            report.zone_name,
            today.display_label(today_date),
            report.last_update
        ))));
        for eff in &today.effects {
            let row = action_row();
            row.set_title(&biowetter::short_effect_name(&eff.name));
            let raw_value = eff.raw_value.trim();
            let val_text = if (de || eff.name.contains("Thermische")) && !raw_value.is_empty() {
                raw_value.to_string()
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

fn fire_danger_group(
    report: &FireDangerReport,
    title: &str,
    units: Units,
    today: chrono::NaiveDate,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(title);
    let dist = units.number(report.distance_km, 1);
    group.set_description(Some(&glib::markup_escape_text(&tr_fmt(
        "Station {station} ({dist} km) · {date}",
        &[
            ("station", &report.station_name),
            ("dist", &dist),
            ("date", &report.issued_date),
        ],
    ))));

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

fn pollutants_group(air: &AirCurrent, units: Units) -> Option<adw::PreferencesGroup> {
    let entries: [(&str, Option<f64>, &[f64; 4], fn(f64) -> &'static str); 4] = [
        ("PM2.5", air.pm2_5, &tint::PM2_5_LIMITS, tint::pm2_5),
        ("PM10", air.pm10, &tint::PM10_LIMITS, tint::pm10),
        ("Ozone", air.ozone, &tint::OZONE_LIMITS, tint::ozone),
        ("Nitrogen dioxide", air.nitrogen_dioxide, &tint::NITROGEN_DIOXIDE_LIMITS, tint::nitrogen_dioxide),
    ];
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("Pollutants"));
    let mut any = false;
    for (name, value, limits, color_fn) in entries {
        let Some(v) = value else { continue };
        any = true;
        let row = action_row();
        row.set_title(&tr(name));
        let meaning = pollutant_scale(limits, units)
            .into_iter()
            .find(|b| b.contains(v))
            .map(|b| b.meaning)
            .unwrap_or_default();
        let sub = if meaning.is_empty() {
            units.concentration(v)
        } else {
            format!("{} · {meaning}", units.concentration(v))
        };
        row.set_subtitle(&sub);
        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        swatch.add_css_class("metric-swatch");
        swatch.add_css_class(color_fn(v));
        swatch.set_valign(gtk::Align::Center);
        row.add_prefix(&swatch);
        group.add(&row);
    }
    any.then_some(group)
}

fn pollen_level_text(level: Option<crate::pollen::PollenLevel>) -> String {
    match level {
        Some(level) => level.label(),
        None => tr("No data").to_string(),
    }
}

fn source_text(detail: &MetricDetail) -> String {
    if detail.kind == MetricKind::Avalanche {
        if let Some(AvalancheReport::Detailed(d)) = detail.avalanche.as_ref() {
            return match d.source {
                avalanche::AvalancheSource::Canada => "Avalanche Canada".to_string(),
                avalanche::AvalancheSource::Norway => {
                    if d.landslide.is_some() && d.used_kartverket {
                        "NVE / Varsom · Kartverket".to_string()
                    } else {
                        "NVE / Varsom".to_string()
                    }
                }
                avalanche::AvalancheSource::Alpine(service) => {
                    avalanche::alpine_service_name(service).to_string()
                }
            };
        }
    }
    regenschirm_core::viewmodel::source_text_for_sources(
        detail.kind,
        detail.dwd_uv.is_some(),
        detail.provider,
        detail.air_source.as_deref(),
        detail.pollen.as_ref().and_then(|p| p.source.as_deref()),
    )
}

/// One-sentence assessment of the current value, preferring the matching scale
/// band and special-casing metrics whose tint is not derived from a numeric band.
fn assessment(detail: &MetricDetail, units: Units) -> String {
    if detail.kind == MetricKind::Pressure {
        return pressure_assessment(detail.pressure.as_ref(), units);
    }
    if detail.kind == MetricKind::Aurora {
        return match detail.raw {
            Some(score) if score >= 60.0 => tr("Good chance of aurora at a dark, clear spot."),
            Some(score) if score >= 30.0 => tr("Aurora may be visible if the sky stays clear."),
            Some(score) if score > 0.0 => tr("Only a small chance of aurora right now."),
            _ => tr("No aurora expected right now."),
        };
    }
    if detail.kind == MetricKind::Moon {
        return tr(
            "The illuminated fraction describes the phase, but not whether the moon is visible through clouds.",
        );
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
    let bands = if detail.kind == MetricKind::Avalanche
        && detail.avalanche.as_ref().is_some_and(|r| r.is_landslide_only())
    {
        landslide_scale()
    } else {
        scale_for_detail(detail, units)
    };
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

fn scale_for_detail(detail: &MetricDetail, units: Units) -> Vec<Band> {
    if detail.kind == MetricKind::AirQuality
        && detail.air.as_ref().is_some_and(|air| air.aqhi.is_some())
    {
        return aqhi_scale();
    }
    scale_for(detail.kind, units)
}

fn aqhi_scale() -> Vec<Band> {
    vec![
        band(
            f64::NEG_INFINITY,
            true,
            Some(3.5),
            false,
            "1–3".into(),
            tr("Low"),
            css(tint::aqi(AqiLevel::Good)),
        ),
        band(
            3.5,
            true,
            Some(6.5),
            false,
            "4–6".into(),
            tr("Moderate"),
            css(tint::aqi(AqiLevel::Moderate)),
        ),
        band(
            6.5,
            true,
            Some(10.0),
            true,
            "7–10".into(),
            tr("High"),
            css(tint::aqi(AqiLevel::Poor)),
        ),
        band(
            10.0,
            false,
            None,
            false,
            "10+".into(),
            tr("Very high"),
            css(tint::aqi(AqiLevel::ExtremelyPoor)),
        ),
    ]
}

/// Range bands used for both the legend and the assessment text; signal-only
/// metrics have no numeric bands.
fn scale_for(kind: MetricKind, units: Units) -> Vec<Band> {
    match kind {
        MetricKind::Wind => wind_scale(units, false),
        MetricKind::Pressure => pressure_scale(),
        MetricKind::Visibility => visibility_scale(units),
        MetricKind::Humidity => humidity_scale(units),
        MetricKind::CloudCover => cloud_scale(),
        MetricKind::Precipitation => precipitation_scale(units),
        MetricKind::Sunshine => sunshine_scale(units),
        MetricKind::AirQuality => aqi_scale(units),
        MetricKind::UvIndex => uv_scale(units),
        MetricKind::FireDanger => fire_danger_scale(),
        MetricKind::Avalanche => avalanche_scale(),
        MetricKind::Sun | MetricKind::Moon | MetricKind::Pollen | MetricKind::Biowetter
        | MetricKind::Flood | MetricKind::Aurora => Vec::new(),
    }
}

fn day_label(date: &str) -> String {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|d| super::weekday_short(chrono::Datelike::weekday(&d)))
        .unwrap_or_else(|_| date.to_string())
}

fn bulletin_row(parent: &adw::ApplicationWindow, url: &str) -> adw::ActionRow {
    let row = action_row();
    row.set_title(&tr("Open official bulletin ↗"));
    row.set_activatable(true);
    let icon = gtk::Image::from_icon_name("go-next-symbolic");
    icon.add_css_class("dim-label");
    row.add_suffix(&icon);
    let weak = parent.downgrade();
    let url = url.to_string();
    row.connect_activated(move |_| {
        if let Some(parent) = weak.upgrade() {
            gtk::UriLauncher::new(&url).launch(Some(&parent), gio::Cancellable::NONE, |_| {});
        }
    });
    row
}

fn avalanche_groups(
    section: &avalanche::AvalancheSection,
    parent: &adw::ApplicationWindow,
) -> Vec<adw::PreferencesGroup> {
    let mut groups = Vec::new();
    let main = adw::PreferencesGroup::new();
    let title = if section.region.is_empty() {
        tr("Avalanche")
    } else {
        section.region.clone()
    };
    main.set_title(&glib::markup_escape_text(&title));
    if !section.summary.is_empty() {
        main.set_description(Some(&glib::markup_escape_text(&section.summary)));
    }
    for (label, level) in &section.elevations {
        let row = action_row();
        row.set_title(&avalanche::format_elevation_label(label));
        row.set_subtitle(&format!("{level} · {}", avalanche::level_label(*level)));
        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        swatch.add_css_class("metric-swatch");
        match tint::avalanche(*level) {
            Some(class) => swatch.add_css_class(class),
            None => swatch.add_css_class("metric-swatch-neutral"),
        }
        swatch.set_valign(gtk::Align::Center);
        row.add_prefix(&swatch);
        main.add(&row);
    }
    if !section.bulletin_url.is_empty() {
        main.add(&bulletin_row(parent, &section.bulletin_url));
    }
    groups.push(main);

    if !section.problems.is_empty() {
        let problems = adw::PreferencesGroup::new();
        problems.set_title(&tr("Avalanche problems"));
        for problem in &section.problems {
            let row = action_row();
            row.set_title(&avalanche::format_problem_name(&problem.name));
            let mut parts = Vec::new();
            if !problem.elevations.is_empty() {
                parts.push(
                    problem
                        .elevations
                        .iter()
                        .map(|elevation| avalanche::format_elevation_label(elevation))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            if !problem.aspects.is_empty() {
                parts.push(avalanche::format_aspects(&problem.aspects));
            }
            if !problem.likelihood.is_empty() {
                parts.push(problem.likelihood.clone());
            }
            if !problem.size.is_empty() {
                parts.push(problem.size.clone());
            }
            let mut details = parts.join(" · ");
            if !problem.comment.is_empty() {
                if !details.is_empty() {
                    details.push_str(" — ");
                }
                details.push_str(&problem.comment);
            }
            row.set_subtitle(&details);
            problems.add(&row);
        }
        groups.push(problems);
    }

    if !section.outlook.is_empty() {
        let outlook = adw::PreferencesGroup::new();
        outlook.set_title(&tr("Outlook"));
        for day in &section.outlook {
            let row = action_row();
            row.set_title(&day_label(&day.date));
            row.set_subtitle(&format!("{} · {}", day.level, avalanche::level_label(day.level)));
            let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            swatch.add_css_class("metric-swatch");
            match tint::avalanche(day.level) {
                Some(class) => swatch.add_css_class(class),
                None => swatch.add_css_class("metric-swatch-neutral"),
            }
            swatch.set_valign(gtk::Align::Center);
            row.add_prefix(&swatch);
            outlook.add(&row);
        }
        groups.push(outlook);
    }

    if !section.advices.is_empty() {
        let advices = adw::PreferencesGroup::new();
        advices.set_title(&tr("Terrain and travel advice"));
        for advice in &section.advices {
            advices.add(&text_label(advice));
        }
        groups.push(advices);
    }
    groups
}

fn landslide_groups(
    section: &avalanche::LandslideSection,
    parent: &adw::ApplicationWindow,
) -> Vec<adw::PreferencesGroup> {
    let mut groups = Vec::new();
    let main = adw::PreferencesGroup::new();
    main.set_title(&tr("Landslide"));
    if !section.headline.is_empty() {
        main.set_description(Some(&glib::markup_escape_text(&section.headline)));
    }
    let rows = [
        (tr("Danger type"), &section.danger_type),
        (tr("Warning"), &section.warning_text),
        (tr("Advice"), &section.advice_text),
        (tr("Consequences"), &section.consequence_text),
    ];
    for (label, value) in rows {
        if value.is_empty() {
            continue;
        }
        let row = action_row();
        row.set_title(&label);
        row.set_subtitle(value);
        main.add(&row);
    }
    if !section.outlook.is_empty() {
        for day in &section.outlook {
            let row = action_row();
            row.set_title(&day_label(&day.date));
            row.set_subtitle(&format!(
                "{} · {}",
                day.level,
                avalanche::landslide_level_label(day.level),
            ));
            main.add(&row);
        }
    }
    if !section.bulletin_url.is_empty() {
        main.add(&bulletin_row(parent, &section.bulletin_url));
    }
    groups.push(main);
    groups
}

fn flood_group(report: &FloodReport, units: Units) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("River gauge"));
    let station = action_row();
    station.set_title(&tr("Station"));
    station.set_subtitle(&format!("{} · {}", report.station, report.water));
    group.add(&station);
    let level = action_row();
    level.set_title(&tr("Level"));
    level.set_subtitle(&report.format_level(&units));
    group.add(&level);
    let updated = action_row();
    updated.set_title(&tr("Updated"));
    updated.set_subtitle(&report.updated);
    group.add(&updated);
    group
}

fn aurora_group(report: &regenschirm_core::aurora::AuroraReport, units: Units) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&tr("Aurora"));
    let mut rows = vec![
        (tr("Aurora score"), units.percent(report.score as f64)),
        (
            tr("OVATION probability"),
            report
                .probability
                .map(|p| units.percent(p))
                .unwrap_or_else(|| "–".into()),
        ),
        (
            tr("Kp index"),
            report
                .kp_now
                .map(|k| format!("{:.1}", k))
                .unwrap_or_else(|| "–".into()),
        ),
        (
            tr("Cloud cover"),
            report
                .cloud_cover
                .map(|c| units.percent(c))
                .unwrap_or_else(|| "–".into()),
        ),
    ];
    if !report.kp_days.is_empty() {
        let parts: Vec<String> = report
            .kp_days
            .iter()
            .map(|d| {
                let day = chrono::NaiveDate::parse_from_str(&d.date, "%Y-%m-%d")
                    .map(|date| super::weekday_short(chrono::Datelike::weekday(&date)))
                    .unwrap_or_else(|_| d.date.clone());
                format!("{day} {:.1}", d.max_kp)
            })
            .collect();
        rows.push((tr("Kp forecast"), parts.join(" · ")));
    }
    for (label, value) in rows {
        let row = action_row();
        row.set_title(&label);
        row.set_subtitle(&value);
        group.add(&row);
    }
    group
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

fn avalanche_scale() -> Vec<Band> {
    vec![
        band(f64::NEG_INFINITY, true, Some(2.0), false, "1".into(), tr("Low"), css(GREEN)),
        band(2.0, true, Some(3.0), false, "2".into(), tr("Moderate"), css(YELLOW)),
        band(3.0, true, Some(4.0), false, "3".into(), tr("Considerable"), css(ORANGE)),
        band(4.0, true, Some(5.0), false, "4".into(), tr("High"), css(RED)),
        band(5.0, true, None, false, "5".into(), tr("Extreme"), css(VIOLET)),
    ]
}

fn landslide_scale() -> Vec<Band> {
    vec![
        band(f64::NEG_INFINITY, true, Some(2.0), false, "1".into(), tr("Low"), css(GREEN)),
        band(2.0, true, Some(3.0), false, "2".into(), tr("Moderate"), css(YELLOW)),
        band(3.0, true, Some(4.0), false, "3".into(), tr("Considerable"), css(ORANGE)),
        band(4.0, true, None, false, "4".into(), tr("High"), css(RED)),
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

// NaN bounds keep these rows purely descriptive: `Band::contains` never
// matches them. Pressure tint comes from the regional influence classification,
// which `assessment` handles before consulting bands.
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
    fn metric_keys_roundtrip() {
        for kind in MetricKind::ALL {
            assert_eq!(MetricKind::from_key(kind.as_key()), Some(kind));
        }
        assert_eq!(MetricKind::from_key("unknown"), None);
    }

    #[test]
    fn each_numeric_scale_has_exactly_one_band() {
        let u = units();
        let scales: Vec<(&str, Vec<Band>)> = vec![
            ("Wind", scale_for(MetricKind::Wind, u)),
            ("Gusts", wind_scale(u, true)),
            ("Visibility", scale_for(MetricKind::Visibility, u)),
            ("Humidity", scale_for(MetricKind::Humidity, u)),
            ("DewPoint", dew_point_scale(u)),
            ("Precipitation", scale_for(MetricKind::Precipitation, u)),
            ("Sunshine", scale_for(MetricKind::Sunshine, u)),
            ("AirQuality", scale_for(MetricKind::AirQuality, u)),
            ("AQHI", aqhi_scale()),
            ("UvIndex", scale_for(MetricKind::UvIndex, u)),
            ("PM2.5", pollutant_scale(&tint::PM2_5_LIMITS, u)),
            ("PM10", pollutant_scale(&tint::PM10_LIMITS, u)),
            ("Ozone", pollutant_scale(&tint::OZONE_LIMITS, u)),
            ("NO2", pollutant_scale(&tint::NITROGEN_DIOXIDE_LIMITS, u)),
            ("FireDanger", scale_for(MetricKind::FireDanger, u)),
            ("Avalanche", scale_for(MetricKind::Avalanche, u)),
            ("Landslide", landslide_scale()),
        ];
        for (name, bands) in scales {
            // The limits themselves are where a band edge slips: every one must
            // belong to exactly one band, and so must the values just around it.
            let limits = tint::WIND_LIMITS.iter()
                .chain(&tint::VISIBILITY_LIMITS)
                .chain(&tint::HUMIDITY_COMFORT)
                .chain(&tint::HUMIDITY_BOUNDS)
                .chain(&tint::DEW_POINT_LIMITS)
                .chain(&tint::PRECIPITATION_LIMITS)
                .chain(&tint::SUNSHINE_LIMITS)
                .chain(&tint::PM2_5_LIMITS)
                .chain(&tint::PM10_LIMITS)
                .chain(&tint::OZONE_LIMITS)
                .chain(&tint::NITROGEN_DIOXIDE_LIMITS)
                .chain(&UV_BOUNDS)
                .chain(&AQI_BOUNDS)
                .chain(&[3.5, 6.5, 10.0]);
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
                    "expected one band in {name} at {value}, got {matches}"
                );
            }
        }
    }

    #[test]
    fn aqhi_scale_matches_aqhi_level_boundaries() {
        let bands = aqhi_scale();
        for value in [1.0, 3.4, 3.5, 6.4, 6.5, 10.0, 10.1] {
            let band = bands.iter().find(|b| b.contains(value)).expect("a band");
            assert_eq!(band.meaning, tr(crate::air::aqhi_level(value).0), "AQHI {value}");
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
            gusts: None,
            dew_point: None,
            sun: None,
            air: None,
            air_source: None,
            pressure: None,
            pollen: None,
            solar_wm2: None,
            dwd_uv: None,
            uv_peak_time: None,
            biowetter: None,
            fire_danger: None,
            flood: None,
            aurora: None,
            avalanche: None,
            place_today: None,
            provider: None,
            settings: None,
        };
        let text = assessment(&detail, units());
        assert!(text.contains("overcast"), "{text}");
        assert!(text.contains("88 %"), "{text}");
    }
}
