//! "Now" section: current conditions. The tinted metric tiles it fills are
//! placed at the very bottom of the window.

use super::details::{self, MetricDetail, MetricKind};
use super::{condition_text, section::Section, tint, weather_icon};
use crate::air::{AirResponse, AqiLevel, UvLevel};
use crate::api;
use crate::i18n::{tr, tr_fmt};
use crate::pressure::{self, Influence};
use crate::radar::Nowcast;
use crate::sun::{self, SunResponse};
use crate::units::Units;
use chrono::{DateTime, FixedOffset};
use gtk::prelude::*;

#[derive(Clone)]
pub struct CurrentSection {
    pub section: Section,
    place: gtk::Label,
    stamp: gtk::Label,
    temp: gtk::Label,
    temp_unit: gtk::Label,
    icon: gtk::Image,
    condition: gtk::Label,
    feels_like: gtk::Label,
    nowcast_row: gtk::Box,
    nowcast: gtk::Label,
    pub tiles: gtk::FlowBox,
    parent: adw::ApplicationWindow,
}

impl CurrentSection {
    pub fn new(parent: &adw::ApplicationWindow) -> Self {
        let section = Section::new(&tr("Now"));
        let content = &section.content;

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let place = gtk::Label::new(Some(&tr("My location")));
        place.add_css_class("title-2");
        place.set_halign(gtk::Align::Start);
        place.set_hexpand(true);
        place.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let stamp = gtk::Label::new(None);
        stamp.add_css_class("dim-label");
        stamp.add_css_class("caption");
        stamp.set_halign(gtk::Align::End);
        header.append(&place);
        header.append(&stamp);
        content.append(&header);

        let hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        hero.set_halign(gtk::Align::Start);
        let icon = gtk::Image::from_icon_name("weather-overcast-symbolic");
        icon.set_pixel_size(64);
        hero.append(&icon);
        let hero_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let temp_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        temp_row.set_valign(gtk::Align::Baseline);
        let temp = gtk::Label::new(Some("–"));
        temp.add_css_class("title-1");
        let temp_unit = gtk::Label::new(None);
        temp_unit.add_css_class("title-3");
        temp_unit.add_css_class("dim-label");
        temp_unit.set_valign(gtk::Align::Baseline);
        temp_row.append(&temp);
        temp_row.append(&temp_unit);
        let condition = gtk::Label::new(None);
        condition.set_halign(gtk::Align::Start);
        condition.add_css_class("dim-label");
        let feels_like = gtk::Label::new(None);
        feels_like.set_halign(gtk::Align::Start);
        feels_like.add_css_class("caption");
        feels_like.add_css_class("dim-label");
        feels_like.set_visible(false);
        hero_text.append(&temp_row);
        hero_text.append(&condition);
        hero_text.append(&feels_like);
        hero.append(&hero_text);
        content.append(&hero);

        let nowcast_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let nowcast_icon = gtk::Image::from_icon_name("weather-showers-symbolic");
        nowcast_icon.set_pixel_size(16);
        let nowcast = gtk::Label::new(None);
        nowcast.add_css_class("dim-label");
        nowcast_row.append(&nowcast_icon);
        nowcast_row.append(&nowcast);
        nowcast_row.set_visible(false);
        content.append(&nowcast_row);

        let tiles = gtk::FlowBox::new();
        tiles.set_selection_mode(gtk::SelectionMode::None);
        tiles.set_min_children_per_line(2);
        tiles.set_max_children_per_line(4);
        tiles.set_row_spacing(8);
        tiles.set_column_spacing(8);
        tiles.set_homogeneous(true);

        Self {
            section, place, stamp, temp, temp_unit, icon, condition, feels_like,
            nowcast_row, nowcast, tiles,
            parent: parent.clone(),
        }
    }

    pub fn set_place(&self, name: &str) {
        self.place.set_text(name);
    }

    /// Rain nowcast from the radar, shown only when rain is current or due.
    pub fn set_nowcast(&self, nc: Option<&Nowcast>, units: &Units) {
        match nowcast_text(nc, units) {
            Some(text) => {
                self.nowcast.set_text(&text);
                self.nowcast_row.set_visible(true);
            }
            None => self.nowcast_row.set_visible(false),
        }
    }

    pub fn clear_tiles(&self) {
        while let Some(child) = self.tiles.first_child() { self.tiles.remove(&child); }
    }

    pub fn update(
        &self,
        resp: &api::CurrentResponse,
        air: Option<&AirResponse>,
        sun_resp: Option<&SunResponse>,
        pressure: Option<&pressure::Analysis>,
        pollen_report: Option<&crate::pollen::PollenReport>,
        units: &Units,
    ) {
        let w = &resp.weather;
        if let Some(ts) = api::parse_ts(&w.timestamp) {
            self.stamp.set_text(&tr_fmt("As of {time}", &[("time", &units.clock(&ts))]));
        }
        match w.temperature {
            Some(t) => {
                self.temp.set_text(&units.temperature_value(t));
                self.temp_unit.set_text(units.temperature_suffix());
            }
            None => { self.temp.set_text("–"); self.temp_unit.set_text(""); }
        }
        self.icon.set_icon_name(Some(weather_icon(w.icon.as_deref())));
        self.condition.set_text(&condition_text(w.condition.as_deref()));
        match w.temperature {
            Some(t) => {
                let at = crate::units::apparent_temperature(
                    t,
                    w.relative_humidity,
                    w.wind_speed_10,
                );
                self.feels_like.set_text(&tr_fmt(
                    "Feels like {temp}",
                    &[("temp", &units.temperature(at))],
                ));
                self.feels_like.set_visible(true);
            }
            None => self.feels_like.set_visible(false),
        }

        self.clear_tiles();

        let add = |kind: MetricKind,
                   icon: &str,
                   label: &str,
                   value: Option<String>,
                   tint: Option<&str>,
                   raw: Option<f64>| {
            if let Some(value) = value {
                let detail = MetricDetail {
                    kind,
                    value: value.clone(),
                    raw,
                    pressure: pressure.cloned(),
                    pollen: pollen_report.cloned(),
                };
                let parent = self.parent.clone();
                let units = *units;
                let tile = super::metric_tile(icon, label, &value, tint, move || {
                    details::show(&parent, &detail, units);
                });
                self.tiles.insert(&tile, -1);
            }
        };

        // Weather: wind, atmosphere, sky.
        let wind = match (w.wind_speed_10, w.wind_direction_10) {
            (Some(s), Some(d)) => Some(format!("{} {}", crate::units::direction(d), units.wind(s))),
            (Some(s), None) => Some(units.wind(s)),
            _ => None,
        };
        add(MetricKind::Wind, "weather-windy-symbolic", &tr("Wind"), wind,
            w.wind_speed_10.and_then(tint::wind), w.wind_speed_10);
        add(MetricKind::Gusts, "weather-windy-symbolic", &tr("Gusts"),
            w.wind_gust_speed_10.map(|v| units.wind(v)),
            w.wind_gust_speed_10.and_then(tint::wind), w.wind_gust_speed_10);
        let pressure_tint = pressure.and_then(|p| match p.influence {
            Influence::High => Some(tint::BLUE),
            Influence::Low => Some(tint::RED),
            Influence::Neutral => None,
        });
        add(MetricKind::Pressure, "pressure-symbolic", &tr("Pressure"),
            w.pressure_msl.map(|v| units.pressure(v)), pressure_tint, w.pressure_msl);
        add(MetricKind::Visibility, "view-reveal-symbolic", &tr("Visibility"),
            w.visibility.map(|v| units.visibility(v)),
            w.visibility.and_then(tint::visibility), w.visibility);
        add(MetricKind::Humidity, "humidity-symbolic", &tr("Humidity"),
            w.relative_humidity.map(|v| units.percent(v)),
            w.relative_humidity.and_then(tint::humidity), w.relative_humidity);
        add(MetricKind::DewPoint, "humidity-symbolic", &tr("Dew point"),
            w.dew_point.map(|v| units.temperature(v)),
            w.dew_point.and_then(tint::dew_point), w.dew_point);
        let cloud_tint = w.cloud_cover.and_then(tint::cloud_cover);
        add(MetricKind::CloudCover, "weather-overcast-symbolic", &tr("Cloud cover"),
            w.cloud_cover.map(|v| units.percent(v)), cloud_tint.as_deref(), w.cloud_cover);
        add(MetricKind::Precipitation, "weather-showers-symbolic", &tr("Precipitation (1 h)"),
            w.precipitation_60.map(|v| units.precip(v)),
            w.precipitation_60.and_then(tint::precipitation), w.precipitation_60);
        add(MetricKind::Sunshine, "weather-clear-symbolic", &tr("Sunshine (1 h)"),
            w.sunshine_60.map(|v| units.minutes(v)),
            w.sunshine_60.and_then(tint::sunshine), w.sunshine_60);

        // Sun.
        add(MetricKind::Sunrise, "daytime-sunrise-symbolic", &tr("Sunrise"),
            sun_resp.and_then(|s| s.sunrise.as_deref()).map(|s| clock(s, units)), Some(tint::ORANGE), None);
        add(MetricKind::Sunset, "daytime-sunset-symbolic", &tr("Sunset"),
            sun_resp.and_then(|s| s.sunset.as_deref()).map(|s| clock(s, units)), Some(tint::BLUE), None);
        let day_length = sun_resp.and_then(|s| s.day_length);
        add(MetricKind::DayLength, "preferences-system-time-symbolic", &tr("Day length"),
            day_length.map(duration), day_length.and_then(|s| tint::day_length(s as f64)),
            day_length.map(|s| s as f64));

        // Air quality. Round first so the number and its band always agree.
        let a = air.map(|a| &a.current);
        let aqi = a.and_then(|a| a.european_aqi).map(|v| v.round());
        add(MetricKind::AirQuality, "air-quality-symbolic", &tr("Air quality"),
            aqi.map(|v| format!("{} · {}", units.number(v, 0), tr(AqiLevel::from_aqi(v).key()))),
            aqi.map(|v| tint::aqi(AqiLevel::from_aqi(v))), aqi);
        // Round first so the number and its band always agree.
        let uv = a.and_then(|a| a.uv_index).map(|v| v.round());
        add(MetricKind::UvIndex, "weather-clear-symbolic", &tr("UV index"),
            uv.map(|v| format!(
                "{} · {}", units.number(v, 0), tr(UvLevel::from_index(v).key())
            )),
            uv.map(UvLevel::from_index).map(tint::uv), uv);
        add(MetricKind::Pm25, "particles-symbolic", "PM2.5",
            a.and_then(|a| a.pm2_5).map(|v| units.concentration(v)),
            a.and_then(|a| a.pm2_5).and_then(tint::pm2_5), a.and_then(|a| a.pm2_5));
        add(MetricKind::Pm10, "particles-symbolic", "PM10",
            a.and_then(|a| a.pm10).map(|v| units.concentration(v)),
            a.and_then(|a| a.pm10).and_then(tint::pm10), a.and_then(|a| a.pm10));
        add(MetricKind::Ozone, "gas-symbolic", &tr("Ozone"),
            a.and_then(|a| a.ozone).map(|v| units.concentration(v)),
            a.and_then(|a| a.ozone).and_then(tint::ozone), a.and_then(|a| a.ozone));
        add(MetricKind::NitrogenDioxide, "gas-symbolic", &tr("Nitrogen dioxide"),
            a.and_then(|a| a.nitrogen_dioxide).map(|v| units.concentration(v)),
            a.and_then(|a| a.nitrogen_dioxide).and_then(tint::nitrogen_dioxide),
            a.and_then(|a| a.nitrogen_dioxide));

        if let Some(report) = pollen_report {
            let (value, tone) = match report.highest_today() {
                Some((kind, level)) => (
                    format!("{} · {}", kind.label(), level.label()),
                    tint::pollen(level),
                ),
                None if report.has_today_data() => (tr("No load"), None),
                None => (tr("No data"), None),
            };
            add(MetricKind::Pollen, "weather-windy-symbolic", &tr("Pollen"),
                Some(value), tone, None);
        }

        // Moon last.
        if sun_resp.map(|s| s.moon_phase.is_some() || s.moon_illumination.is_some()).unwrap_or(false) {
            self.tiles.insert(&moon_tile(sun_resp, units, &self.parent), -1);
        }

        self.section.show();
    }
}

/// Clock time in the API's timezone, or an en dash.
fn clock(ts: &str, units: &Units) -> String {
    api::parse_ts(ts)
        .map(|t| units.clock(&t))
        .unwrap_or_else(|| "–".into())
}

fn duration(seconds: u64) -> String {
    tr_fmt("{hours} h {minutes} min", &[
        ("hours", &(seconds / 3600).to_string()),
        ("minutes", &((seconds % 3600) / 60).to_string()),
    ])
}

/// Moon tile: the card itself is the moon; the lit fraction follows the phase.
fn moon_tile(
    resp: Option<&SunResponse>,
    units: &Units,
    parent: &adw::ApplicationWindow,
) -> gtk::Button {
    let (card, inner) = super::tile_shell(None);
    let phase = resp.and_then(|s| s.moon_phase.as_deref()).unwrap_or("");
    let illum = resp.and_then(|s| s.moon_illumination);
    // The API reports slightly less than 100 % for a full moon; render it full
    // instead of leaving a thin shadow sliver that looks like a glitch.
    let value = if phase == "Full Moon" { 100.0 } else { illum.unwrap_or(0.0) };

    let phase_name = tr(sun::moon_phase_key(phase));
    let sub_text = match illum {
        Some(v) => format!("{} %", units.number(v, 1)),
        None => "–".into(),
    };
    // The arrow shows waxing/waning; the phase label stays short enough for
    // the four-column FlowBox with German phase names.
    let phase_label = match phase {
        "Full Moon" => tr("Full moon"),
        "New Moon" => tr("New moon"),
        "Waxing Crescent" | "Waning Crescent" => tr("Crescent"),
        "First Quarter" | "Last Quarter" => tr("Quarter"),
        "Waxing Gibbous" | "Waning Gibbous" => tr("Gibbous"),
        _ => tr("Unknown"),
    };
    let arrow = if phase.is_empty() || phase == "Full Moon" || phase == "New Moon" {
        ""
    } else if sun::is_waxing(phase) {
        "↑"
    } else {
        "↓"
    };
    let head_text = if arrow.is_empty() {
        format!("{} · {}", tr("Moon"), sub_text)
    } else {
        format!("{} · {} {}", tr("Moon"), sub_text, arrow)
    };

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let icon = gtk::Image::from_icon_name("weather-clear-night-symbolic");
    icon.set_pixel_size(18);
    icon.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(&head_text));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    head.append(&icon);
    head.append(&label);

    let name = gtk::Label::new(Some(&phase_label));
    name.add_css_class("title-4");
    name.set_xalign(0.0);
    // Keep the tile on one value line so it does not make the homogeneous
    // FlowBox taller than the other metric tiles.
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_lines(1);
    name.set_max_width_chars(16);

    let detail = MetricDetail {
        kind: MetricKind::Moon,
        value: if illum.is_some() { format!("{phase_name} · {sub_text}") } else { phase_name },
        raw: illum,
        pressure: None,
        pollen: None,
    };
    let units = *units;
    let parent = parent.clone();
    let accessible = format!("{}: {}. {}", tr("Moon"), detail.value, tr("Show details"));
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&tr("Show details")));
    card.connect_clicked(move |_| details::show(&parent, &detail, units));

    super::set_moon_gradient(&card, value, sun::is_waxing(phase), adw::StyleManager::default().is_dark());
    inner.append(&head);
    inner.append(&name);
    card
}

/// Human readable radar nowcast, `None` when it is dry or unknown so the row
/// stays hidden.
pub fn nowcast_text(nc: Option<&Nowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        Nowcast::Dry => None,
        Nowcast::Raining { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Raining · until about {time}", &[("time", &clock(end))]),
            None => tr("Currently raining"),
        }),
        Nowcast::Starting { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Rain in the next few minutes")
            } else {
                tr_fmt(
                    "Rain in about {minutes} minutes",
                    &[("minutes", &starts_in_min.to_string())],
                )
            };
            if let Some(end) = ends_at {
                text.push_str(" · ");
                text.push_str(&tr_fmt("until about {time}", &[("time", &clock(end))]));
            }
            Some(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hhmm: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(&format!("2026-11-30T{hhmm}:00+01:00")).expect("timestamp")
    }

    fn test_units(clock_12h: bool) -> Units {
        Units {
            temp: crate::units::TempUnit::C,
            wind: crate::units::WindUnit::Kmh,
            pressure: crate::units::PressureUnit::Hpa,
            precip: crate::units::PrecipUnit::Mm,
            vis: crate::units::VisUnit::M,
            comma: false,
            clock_12h,
        }
    }

    #[test]
    fn nowcast_text_covers_every_state() {
        let units = test_units(false);
        assert_eq!(nowcast_text(None, &units), None);
        assert_eq!(nowcast_text(Some(&Nowcast::Dry), &units), None);

        let raining =
            nowcast_text(Some(&Nowcast::Raining { ends_at: Some(at("14:40")) }), &units).unwrap();
        assert!(raining.contains("Raining"), "{raining}");
        assert!(raining.contains("14:40"), "{raining}");

        let raining = nowcast_text(Some(&Nowcast::Raining { ends_at: None }), &units).unwrap();
        assert_eq!(raining, "Currently raining");

        let soon = nowcast_text(Some(&Nowcast::Starting {
            starts_in_min: 5,
            ends_at: None,
        }), &units)
        .unwrap();
        assert!(soon.contains("next few minutes"), "{soon}");

        let later = nowcast_text(Some(&Nowcast::Starting {
            starts_in_min: 25,
            ends_at: Some(at("15:10")),
        }), &units)
        .unwrap();
        assert!(later.contains("25 minutes"), "{later}");
        assert!(later.contains("15:10"), "{later}");
    }

    #[test]
    fn nowcast_text_follows_the_clock_preference() {
        let units = test_units(true);
        let raining =
            nowcast_text(Some(&Nowcast::Raining { ends_at: Some(at("14:40")) }), &units).unwrap();
        assert!(raining.contains("2:40 PM"), "{raining}");
    }
}
