//! "Now" section: current conditions. The tinted metric tiles it fills are
//! placed at the very bottom of the window.

use super::details::{self, MetricDetail, MetricKind};
use super::{condition_text, gauges, section::Section, tint, weather_icon};
use crate::air::{AirResponse, AqiLevel, UvLevel};
use crate::api;
use crate::biowetter::{self, BiowetterReport};
use crate::fire_danger::{self, FireDangerReport};
use crate::i18n::{tr, tr_fmt};
use crate::pollen::PollenKind;
use crate::pressure::{self, Influence, Trend};
use crate::radar::Nowcast;
use crate::settings::Settings;
use crate::storms::StormNowcast;
use crate::sun::{self, SunResponse};
use crate::units::Units;
use crate::uv::DwdUvReport;
use chrono::{DateTime, FixedOffset, Timelike};
use gtk::prelude::*;

#[derive(Clone)]
pub struct CurrentSection {
    pub section: Section,
    /// Weather column and pinned favourites; stacked on narrow windows.
    pub hero_columns: gtk::Box,
    place: gtk::Label,
    stamp: gtk::Label,
    station: gtk::Label,
    temp: gtk::Label,
    temp_unit: gtk::Label,
    icon: gtk::Image,
    condition: gtk::Label,
    high_low: gtk::Label,
    feels_like: gtk::Label,
    nowcast_btn: gtk::Button,
    nowcast: gtk::Label,
    storm_btn: gtk::Button,
    storm_label: gtk::Label,
    report_btn: gtk::Button,
    report_label: gtk::Label,
    pinned_row: gtk::FlowBox,
    pub tiles: gtk::FlowBox,
    parent: glib::WeakRef<adw::ApplicationWindow>,
}

impl CurrentSection {
    pub fn new(parent: &adw::ApplicationWindow) -> Self {
        let section = Section::new("");

        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("card");
        card.add_css_class("hero-card");

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let place = gtk::Label::new(Some(&tr("My location")));
        place.add_css_class("title-2");
        place.set_halign(gtk::Align::Start);
        place.set_hexpand(true);
        place.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let stamp = gtk::Label::new(None);
        stamp.add_css_class("dim-label");
        stamp.add_css_class("caption");
        stamp.add_css_class("numeric");
        stamp.set_halign(gtk::Align::End);
        header.append(&place);
        header.append(&stamp);
        card.append(&header);

        let station = gtk::Label::new(None);
        station.add_css_class("caption");
        station.add_css_class("dim-label");
        station.set_halign(gtk::Align::Start);
        station.set_ellipsize(gtk::pango::EllipsizeMode::End);
        station.set_visible(false);
        card.append(&station);

        let hero_columns = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let left = gtk::Box::new(gtk::Orientation::Vertical, 6);
        left.set_hexpand(true);

        let hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        hero.set_halign(gtk::Align::Start);
        let icon = gtk::Image::from_icon_name("regenschirm-cloudy");
        icon.set_pixel_size(64);
        hero.append(&icon);
        let hero_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let temp_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        temp_row.set_valign(gtk::Align::Baseline);
        let temp = gtk::Label::new(Some("–"));
        temp.add_css_class("hero-temp");
        let temp_unit = gtk::Label::new(None);
        temp_unit.add_css_class("title-3");
        temp_unit.add_css_class("dim-label");
        temp_unit.set_valign(gtk::Align::Baseline);
        temp_row.append(&temp);
        temp_row.append(&temp_unit);
        let condition = gtk::Label::new(None);
        condition.set_halign(gtk::Align::Start);
        condition.add_css_class("dim-label");
        let high_low = gtk::Label::new(None);
        high_low.set_halign(gtk::Align::Start);
        high_low.add_css_class("caption");
        high_low.add_css_class("dim-label");
        high_low.add_css_class("numeric");
        high_low.set_visible(false);
        let feels_like = gtk::Label::new(None);
        feels_like.set_halign(gtk::Align::Start);
        feels_like.add_css_class("caption");
        feels_like.add_css_class("dim-label");
        feels_like.set_visible(false);
        hero_text.append(&temp_row);
        hero_text.append(&condition);
        hero_text.append(&high_low);
        hero_text.append(&feels_like);
        hero.append(&hero_text);
        left.append(&hero);

        let nowcast_btn = gtk::Button::new();
        nowcast_btn.add_css_class("flat");
        nowcast_btn.set_halign(gtk::Align::Start);
        let nowcast_inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let nowcast_icon = gtk::Image::from_icon_name("rain-symbolic");
        nowcast_icon.set_pixel_size(16);
        let nowcast = gtk::Label::new(None);
        nowcast.add_css_class("dim-label");
        nowcast_inner.append(&nowcast_icon);
        nowcast_inner.append(&nowcast);
        nowcast_btn.set_child(Some(&nowcast_inner));
        nowcast_btn.set_tooltip_text(Some(&tr("Show the rain radar")));
        nowcast_btn.set_visible(false);
        left.append(&nowcast_btn);

        let storm_btn = gtk::Button::new();
        storm_btn.add_css_class("flat");
        storm_btn.set_halign(gtk::Align::Start);
        let storm_inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let storm_icon = gtk::Image::from_icon_name("storm-symbolic");
        storm_icon.set_pixel_size(16);
        let storm_label = gtk::Label::new(None);
        storm_label.add_css_class("warning");
        storm_inner.append(&storm_icon);
        storm_inner.append(&storm_label);
        storm_btn.set_child(Some(&storm_inner));
        storm_btn.set_tooltip_text(Some(&tr("Show the rain radar")));
        storm_btn.set_visible(false);
        left.append(&storm_btn);

        let pinned_row = gtk::FlowBox::new();
        pinned_row.set_selection_mode(gtk::SelectionMode::None);
        pinned_row.set_min_children_per_line(1);
        pinned_row.set_max_children_per_line(2);
        pinned_row.set_row_spacing(6);
        pinned_row.set_column_spacing(6);
        pinned_row.set_homogeneous(true);
        pinned_row.set_halign(gtk::Align::End);
        pinned_row.set_valign(gtk::Align::Center);
        pinned_row.set_visible(false);

        hero_columns.append(&left);
        hero_columns.append(&pinned_row);
        card.append(&hero_columns);

        let report_btn = gtk::Button::new();
        report_btn.add_css_class("flat");
        report_btn.add_css_class("hero-report");
        report_btn.set_visible(false);
        let report_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let report_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
        report_icon.set_pixel_size(16);
        report_icon.set_valign(gtk::Align::Center);
        let report_label = gtk::Label::new(None);
        report_label.set_hexpand(true);
        report_label.set_xalign(0.0);
        report_label.add_css_class("caption");
        report_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let chevron = gtk::Image::from_icon_name("go-next-symbolic");
        chevron.add_css_class("dim-label");
        chevron.set_pixel_size(14);
        report_row.append(&report_icon);
        report_row.append(&report_label);
        report_row.append(&chevron);
        report_btn.set_child(Some(&report_row));
        card.append(&report_btn);
        section.content.append(&card);

        let tiles = gtk::FlowBox::new();
        tiles.set_selection_mode(gtk::SelectionMode::None);
        tiles.set_min_children_per_line(2);
        tiles.set_max_children_per_line(3);
        tiles.set_row_spacing(8);
        tiles.set_column_spacing(8);
        tiles.set_homogeneous(true);

        Self {
            section, hero_columns, place, stamp, station, temp, temp_unit, icon, condition,
            high_low, feels_like, nowcast_btn, nowcast, storm_btn, storm_label, report_btn,
            report_label, pinned_row, tiles, parent: parent.downgrade(),
        }
    }

    pub fn connect_radar_clicked(&self, f: impl Fn() + 'static) {
        let f = std::rc::Rc::new(f);
        let a = f.clone();
        self.nowcast_btn.connect_clicked(move |_| a());
        self.storm_btn.connect_clicked(move |_| f());
    }

    pub fn connect_report_clicked(&self, f: impl Fn() + 'static) {
        self.report_btn.connect_clicked(move |_| f());
    }

    /// Headline teaser for the DWD weather situation; hidden outside Germany.
    pub fn set_report(&self, report: Option<&crate::report::DwdReport>) {
        let Some(report) = report.filter(|r| !r.headline.is_empty() || !r.area_name.is_empty())
        else {
            self.report_btn.set_visible(false);
            return;
        };
        let text = if report.headline.is_empty() {
            tr("Weather situation (DWD)")
        } else {
            format!("{} · {}", tr("Weather situation (DWD)"), report.headline)
        };
        self.report_label.set_text(&text);
        self.report_btn.set_tooltip_text(Some(&text));
        self.report_btn.update_property(&[gtk::accessible::Property::Label(&format!(
            "{text}. {}",
            tr("Show details")
        ))]);
        self.report_btn.set_visible(true);
    }

    pub fn set_place(&self, name: &str) {
        self.place.set_text(name);
    }

    /// Rain nowcast from the radar, shown only when rain is current or due.
    pub fn set_nowcast(&self, nc: Option<&Nowcast>, units: &Units) {
        match nowcast_text(nc, units) {
            Some(text) => {
                self.nowcast.set_text(&text);
                self.nowcast_btn.update_property(&[gtk::accessible::Property::Label(&format!(
                    "{text}. {}",
                    tr("Show the rain radar")
                ))]);
                self.nowcast_btn.set_visible(true);
            }
            None => self.nowcast_btn.set_visible(false),
        }
    }

    /// Thunderstorm nowcast from DWD lightning polygons, shown when active/approaching.
    pub fn set_storm_nowcast(&self, nc: Option<&StormNowcast>, units: &Units) {
        match storm_nowcast_text(nc, units) {
            Some(text) => {
                self.storm_label.set_text(&text);
                self.storm_btn.update_property(&[gtk::accessible::Property::Label(&format!(
                    "{text}. {}",
                    tr("Show the rain radar")
                ))]);
                self.storm_btn.set_visible(true);
            }
            None => self.storm_btn.set_visible(false),
        }
    }

    pub fn clear_tiles(&self) {
        while let Some(child) = self.tiles.first_child() { self.tiles.remove(&child); }
        while let Some(child) = self.pinned_row.first_child() { self.pinned_row.remove(&child); }
        self.pinned_row.set_visible(false);
        self.station.set_visible(false);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        resp: &api::CurrentResponse,
        air: Option<&AirResponse>,
        dwd_uv: Option<&DwdUvReport>,
        sun_resp: Option<&SunResponse>,
        pressure: Option<&pressure::Analysis>,
        pollen_report: Option<&crate::pollen::PollenReport>,
        bio: Option<&BiowetterReport>,
        fire: Option<&FireDangerReport>,
        today: Option<(f64, f64)>,
        pollen_filter: &[PollenKind],
        settings: &Settings,
        units: &Units,
    ) {
        self.clear_tiles();
        let w = &resp.weather;
        let solar_wm2 = w.solar_60.filter(|v| v.is_finite() && *v >= 0.0).map(|kwh| kwh * 1000.0);
        let (today_local, uv_peak_val, uv_peak_time) =
            self.update_hero(resp, air, dwd_uv, today, units);
        let now_local = chrono::Local::now();
        let parent = self.parent.upgrade();

        let hidden = settings.strv("hidden-tiles");
        let pinned: Vec<MetricKind> = settings
            .strv("pinned-tiles")
            .iter()
            .filter_map(|key| MetricKind::from_key(key))
            .filter(|kind| !hidden.iter().any(|key| key == kind.as_key()))
            .take(4)
            .collect();

        let make_detail = |kind: MetricKind, value: String, raw: Option<f64>| MetricDetail {
            kind,
            value,
            raw,
            gusts: (kind == MetricKind::Wind).then_some(w.wind_gust_speed_10).flatten(),
            dew_point: (kind == MetricKind::Humidity).then_some(w.dew_point).flatten(),
            sun: (kind == MetricKind::Sun).then(|| sun_resp.cloned()).flatten(),
            air: (kind == MetricKind::AirQuality).then(|| air.map(|a| a.current.clone())).flatten(),
            pressure: pressure.cloned(),
            pollen: pollen_report.cloned(),
            solar_wm2: (kind == MetricKind::Sunshine).then_some(solar_wm2).flatten(),
            dwd_uv: (kind == MetricKind::UvIndex).then(|| dwd_uv.cloned()).flatten(),
            uv_peak_time: (kind == MetricKind::UvIndex).then(|| uv_peak_time.clone()).flatten(),
            biowetter: (kind == MetricKind::Biowetter).then(|| bio.cloned()).flatten(),
            fire_danger: (kind == MetricKind::FireDanger).then(|| fire.cloned()).flatten(),
            settings: (kind == MetricKind::Pollen).then(|| settings.clone()),
        };

        let pin_or_place = |kind: MetricKind,
                            chip_text: &str,
                            detail: MetricDetail,
                            build_card: &dyn Fn(&adw::ApplicationWindow, MetricDetail, Units) -> gtk::Button| {
            if hidden.iter().any(|key| key == kind.as_key()) {
                return;
            }
            let units = *units;
            if pinned.contains(&kind) {
                let Some(parent) = parent.as_ref() else { return; };
                let weak = parent.downgrade();
                let full = format!("{} · {}. {}", kind.title(), chip_text, tr("Show details"));
                let chip = super::pinned_chip(kind.icon(), chip_text);
                chip.set_tooltip_text(Some(&full));
                chip.update_property(&[gtk::accessible::Property::Label(&full)]);
                chip.connect_clicked(move |_| {
                    if let Some(parent) = weak.upgrade() {
                        details::show(&parent, &detail, units);
                    }
                });
                self.pinned_row.insert(&chip, -1);
            } else {
                let Some(parent) = parent.as_ref() else { return; };
                let card = build_card(parent, detail, units);
                self.tiles.insert(&card, -1);
            }
        };

        let add = |kind: MetricKind,
                   value: Option<String>,
                   tint: Option<&str>,
                   raw: Option<f64>| {
            let Some(value) = value else { return };
            let detail = make_detail(kind, value.clone(), raw);
            let tint = tint.map(str::to_string);
            pin_or_place(kind, &value, detail, &|parent, detail, units| {
                let p = parent.downgrade();
                let d = detail.clone();
                super::metric_tile(
                    kind.icon(),
                    &kind.title(),
                    &detail.value,
                    tint.as_deref(),
                    move || {
                        if let Some(parent) = p.upgrade() {
                            details::show(&parent, &d, units);
                        }
                    },
                )
            });
        };

        // ---- Flagship Bento cards with mini visualisations ----

        // Wind + gusts + compass dial.
        let wind = match (w.wind_speed_10, w.wind_direction_10) {
            (Some(s), Some(d)) => Some(format!("{} {}", crate::units::direction(d), units.wind(s))),
            (Some(s), None) => Some(units.wind(s)),
            _ => None,
        };
        if let Some(value) = wind {
            let gusts_sub = w
                .wind_gust_speed_10
                .map(|g| format!("{} {}", tr("Gusts"), units.wind(g)));
            let detail = make_detail(MetricKind::Wind, value.clone(), w.wind_speed_10);
            let dir = w.wind_direction_10;
            let spd = w.wind_speed_10;
            pin_or_place(MetricKind::Wind, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                let col = value_column(&detail.value, gusts_sub.as_deref());
                body.append(&col);
                body.append(&gauges::wind_compass(dir, spd));
                bento_card(MetricKind::Wind, None, &body, parent, detail, units)
            });
        }

        // Humidity + dew point + horizontal fill bar with comfort-zone marks.
        if let Some(rh) = w.relative_humidity {
            let value = units.percent(rh);
            let dp_sub = w
                .dew_point
                .map(|d| format!("{} {}", tr("Dew point"), units.temperature(d)));
            let bar_rgb = match tint::humidity(rh) {
                Some(tint::GREEN) => (0.20, 0.78, 0.45),
                Some(tint::YELLOW) => (0.90, 0.68, 0.10),
                _ => (0.95, 0.48, 0.12),
            };
            let detail = make_detail(MetricKind::Humidity, value.clone(), Some(rh));
            pin_or_place(MetricKind::Humidity, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, dp_sub.as_deref()));
                body.append(&gauges::horizontal_meter(rh / 100.0, bar_rgb, Some((0.30, 0.70))));
                bento_card(MetricKind::Humidity, None, &body, parent, detail, units)
            });
        }

        // Pressure + regional influence/trend + tick ruler.
        if let Some(hpa) = w.pressure_msl {
            let value = units.pressure(hpa);
            let pressure_tint = pressure.and_then(|p| match p.influence {
                Influence::High => Some(tint::BLUE),
                Influence::Low => Some(tint::RED),
                Influence::Neutral => None,
            });
            let sub = pressure.and_then(pressure_short_sub);
            let detail = make_detail(MetricKind::Pressure, value.clone(), Some(hpa));
            pin_or_place(MetricKind::Pressure, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, sub.as_deref()));
                body.append(&gauges::pressure_scale(hpa));
                bento_card(MetricKind::Pressure, pressure_tint, &body, parent, detail, units)
            });
        }

        // UV index + peak + horizontal level bar.
        let a = air.map(|a| &a.current);
        let uv = a.and_then(|a| a.uv_index).map(|v| v.round());
        let (uv_val_str, uv_sub, uv_raw, uv_lvl) = match uv {
            Some(v) => {
                let lvl = UvLevel::from_index(v);
                let sub = match (uv_peak_val, uv_peak_time.as_deref()) {
                    (Some(p), Some(t)) if (p as f64) > v && p >= 1 => {
                        Some(format!("{} {} ({})", tr("Max"), p, t))
                    }
                    (Some(p), None) if (p as f64) > v && p >= 1 => {
                        Some(format!("{} {}", tr("Max"), p))
                    }
                    _ => None,
                };
                let text = format!("{} · {}", units.number(v, 0), tr(lvl.key()));
                (Some(text), sub, Some(v), Some(lvl))
            }
            None => match (uv_peak_val, uv_peak_time.as_deref()) {
                (Some(p), Some(t)) if p >= 1 => {
                    let lvl = UvLevel::from_index(p as f64);
                    (
                        Some(format!("{} {} · {}", tr("Max"), p, tr(lvl.key()))),
                        Some(t.to_string()),
                        Some(p as f64),
                        Some(lvl),
                    )
                }
                (Some(p), _) => {
                    let lvl = UvLevel::from_index(p as f64);
                    (
                        Some(format!("{} {} · {}", tr("Max"), p, tr(lvl.key()))),
                        None,
                        Some(p as f64),
                        Some(lvl),
                    )
                }
                (None, _) => (None, None, None, None),
            },
        };
        if let Some(value) = uv_val_str {
            let detail = make_detail(MetricKind::UvIndex, value.clone(), uv_raw);
            let frac = uv_raw.unwrap_or(0.0) / 11.0;
            let color = uv_meter_rgb(uv_lvl.unwrap_or(UvLevel::Low));
            pin_or_place(MetricKind::UvIndex, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, uv_sub.as_deref()));
                body.append(&gauges::horizontal_meter(frac, color, None));
                bento_card(MetricKind::UvIndex, None, &body, parent, detail, units)
            });
        }

        // Air quality + segmented EU-AQI bar (pollutants live inside its detail dialog).
        let aqi = a.and_then(|a| a.european_aqi).map(|v| v.round());
        if let Some(v) = aqi {
            let lvl = AqiLevel::from_aqi(v);
            let value = format!("{} · {}", units.number(v, 0), tr(lvl.key()));
            let detail = make_detail(MetricKind::AirQuality, value.clone(), Some(v));
            pin_or_place(MetricKind::AirQuality, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, None));
                body.append(&gauges::aqi_bar(v));
                bento_card(MetricKind::AirQuality, None, &body, parent, detail, units)
            });
        }

        // Sun: sunrise, sunset, day length + horizon sun arc.
        if let Some(s) = sun_resp.filter(|s| s.sunrise.is_some() || s.sunset.is_some()) {
            let sr = s.sunrise.as_deref().map(|t| clock(t, units));
            let ss = s.sunset.as_deref().map(|t| clock(t, units));
            let summary = match (&sr, &ss) {
                (Some(a), Some(b)) => format!("↑ {a} · ↓ {b}"),
                (Some(a), None) => format!("↑ {a}"),
                (None, Some(b)) => format!("↓ {b}"),
                (None, None) => "–".into(),
            };
            let dl_sub = s.day_length.map(duration);
            let detail = make_detail(MetricKind::Sun, summary.clone(), s.day_length.map(|d| d as f64));
            let sr_raw = s.sunrise.clone();
            let ss_raw = s.sunset.clone();
            pin_or_place(MetricKind::Sun, &summary, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let times = gtk::Box::new(gtk::Orientation::Vertical, 2);
                times.set_hexpand(true);
                times.set_valign(gtk::Align::Center);
                if let Some(ref a) = sr {
                    let l = gtk::Label::new(Some(&format!("↑ {a}")));
                    l.add_css_class("heading");
                    l.add_css_class("numeric");
                    l.set_xalign(0.0);
                    times.append(&l);
                }
                if let Some(ref b) = ss {
                    let l = gtk::Label::new(Some(&format!("↓ {b}")));
                    l.add_css_class("heading");
                    l.add_css_class("numeric");
                    l.set_xalign(0.0);
                    times.append(&l);
                }
                if let Some(ref d) = dl_sub {
                    let l = gtk::Label::new(Some(d));
                    l.add_css_class("caption");
                    l.add_css_class("dim-label");
                    l.add_css_class("numeric");
                    l.set_xalign(0.0);
                    times.append(&l);
                }
                body.append(&times);
                body.append(&gauges::sun_arc(sr_raw.as_deref(), ss_raw.as_deref()));
                bento_card(MetricKind::Sun, None, &body, parent, detail, units)
            });
        }

        // ---- Secondary atmospheric, health & hazard cards ----
        add(MetricKind::Visibility,
            w.visibility.map(|v| units.visibility(v)),
            w.visibility.and_then(tint::visibility), w.visibility);
        let cloud_tint = w.cloud_cover.and_then(tint::cloud_cover);
        add(MetricKind::CloudCover,
            w.cloud_cover.map(|v| units.percent(v)),
            cloud_tint.as_deref(), w.cloud_cover);
        add(MetricKind::Precipitation,
            w.precipitation_60.map(|v| units.precip(v)),
            w.precipitation_60.and_then(tint::precipitation), w.precipitation_60);
        add(MetricKind::Sunshine,
            w.sunshine_60.map(|v| units.minutes(v)),
            w.sunshine_60.and_then(tint::sunshine), w.sunshine_60);

        if let Some(report) = pollen_report {
            let (value, tone) = match report.highest_today_filtered(pollen_filter) {
                Some((kind, level)) => (
                    format!("{} · {}", kind.label(), level.label()),
                    tint::pollen(level),
                ),
                None if report.has_today_data_filtered(pollen_filter) => (tr("No load"), None),
                None => (tr("No data"), None),
            };
            add(MetricKind::Pollen, Some(value), tone, None);
        }

        if let Some(bio_rep) = bio {
            if let Some((eff, level)) = bio_rep.highest_for(today_local, now_local.hour()) {
                let text = format!("{} · {}", biowetter::tile_effect_name(&eff.name), level.label());
                add(MetricKind::Biowetter, Some(text), tint::biowetter(level), None);
            }
        }

        if let Some(fire_rep) = fire {
            if let Some(level) = fire_rep.today(today_local).filter(|&l| l >= 3) {
                let text = format!("{level} · {}", fire_danger::level_label(level));
                add(MetricKind::FireDanger, Some(text), tint::fire_danger(level), Some(level as f64));
            }
        }

        // Moon last.
        if sun_resp.map(|s| s.moon_phase.is_some() || s.moon_illumination.is_some()).unwrap_or(false) {
            let parts = moon_parts(sun_resp, units);
            let detail = moon_detail(&parts);
            let prefix = format!("{} · ", tr("Moon"));
            let chip_text = parts.head.strip_prefix(&prefix).unwrap_or(&parts.head);
            pin_or_place(MetricKind::Moon, chip_text, detail, &|parent, _detail, units| {
                moon_tile(&parts, &units, parent)
            });
        }

        self.pinned_row.set_visible(self.pinned_row.first_child().is_some());
        self.section.show();
    }

    /// Update the hero card and return the UV peak used by the tiles.
    fn update_hero(
        &self,
        resp: &api::CurrentResponse,
        air: Option<&AirResponse>,
        dwd_uv: Option<&DwdUvReport>,
        today: Option<(f64, f64)>,
        units: &Units,
    ) -> (chrono::NaiveDate, Option<u8>, Option<String>) {
        let w = &resp.weather;
        if let Some(ts) = api::parse_ts(&w.timestamp) {
            self.stamp.set_text(&tr_fmt("As of {time}", &[("time", &units.clock(&ts))]));
        }
        if let Some(text) = station_line(resp, units) {
            self.station.set_text(&text);
            self.station.set_visible(true);
        } else {
            self.station.set_visible(false);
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
        match today {
            Some((low, high)) => {
                self.high_low.set_text(&tr_fmt(
                    "High {high} · Low {low}",
                    &[
                        ("high", &units.temperature(high)),
                        ("low", &units.temperature(low)),
                    ],
                ));
                self.high_low.set_visible(true);
            }
            None => self.high_low.set_visible(false),
        }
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

        let today_local = chrono::Local::now().date_naive();
        let om_peak = air.and_then(|a| a.today_uv_peak());
        let uv_peak_time = om_peak.as_ref().map(|(_, hhmm)| format_hhmm(hhmm, units.clock_12h));
        let uv_peak_val = dwd_uv
            .and_then(|r| r.for_date(today_local))
            .map(|(today, _, _)| today)
            .or_else(|| om_peak.as_ref().map(|(v, _)| v.round().clamp(0.0, 20.0) as u8));
        (today_local, uv_peak_val, uv_peak_time)
    }
}

fn value_column(value: &str, subtitle: Option<&str>) -> gtk::Box {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 1);
    col.set_hexpand(true);
    col.set_valign(gtk::Align::Center);
    let v = gtk::Label::new(Some(value));
    v.add_css_class("title-4");
    v.add_css_class("numeric");
    v.set_xalign(0.0);
    v.set_wrap(true);
    v.set_max_width_chars(16);
    col.append(&v);
    if let Some(sub) = subtitle {
        let s = gtk::Label::new(Some(sub));
        s.add_css_class("caption");
        s.add_css_class("dim-label");
        s.add_css_class("numeric");
        s.set_xalign(0.0);
        s.set_ellipsize(gtk::pango::EllipsizeMode::End);
        s.set_max_width_chars(20);
        col.append(&s);
    }
    col
}

fn bento_card(
    kind: MetricKind,
    tint: Option<&str>,
    body: &impl IsA<gtk::Widget>,
    parent: &adw::ApplicationWindow,
    detail: MetricDetail,
    units: Units,
) -> gtk::Button {
    let (card, inner) = super::tile_shell();
    inner.append(&super::tile_header(kind.icon(), &kind.title(), tint));
    inner.append(body);
    let accessible = format!("{}: {}. {}", kind.title(), detail.value, tr("Show details"));
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&tr("Show details")));
    let parent = parent.downgrade();
    card.connect_clicked(move |_| {
        if let Some(parent) = parent.upgrade() {
            details::show(&parent, &detail, units);
        }
    });
    card
}

fn pressure_short_sub(p: &pressure::Analysis) -> Option<String> {
    let infl = match p.influence {
        Influence::High => Some(tr("High pressure")),
        Influence::Low => Some(tr("Low pressure")),
        Influence::Neutral => None,
    };
    let trend = match p.trend {
        Trend::Rising => Some(("↗", tr("Rising"))),
        Trend::Falling => Some(("↘", tr("Falling"))),
        Trend::Steady => Some(("→", tr("Steady"))),
        Trend::Unknown => None,
    };
    match (infl, trend) {
        (Some(a), Some((arrow, _))) => Some(format!("{a} {arrow}")),
        (Some(a), None) => Some(a),
        (None, Some((arrow, label))) => Some(format!("{label} {arrow}")),
        (None, None) => None,
    }
}

fn uv_meter_rgb(level: UvLevel) -> (f64, f64, f64) {
    match level {
        UvLevel::Low => (0.20, 0.78, 0.45),
        UvLevel::Moderate => (0.90, 0.68, 0.10),
        UvLevel::High => (0.98, 0.48, 0.12),
        UvLevel::VeryHigh => (0.88, 0.22, 0.24),
        UvLevel::Extreme => (0.64, 0.28, 0.78),
    }
}

fn station_line(resp: &api::CurrentResponse, units: &Units) -> Option<String> {
    let src = resp.primary_source()?;
    let name = src.station_name.as_deref().filter(|s| !s.is_empty())?;
    let mut parts = vec![tr_fmt("Station {name}", &[("name", name)])];
    if let Some(dist_m) = src.distance.filter(|d| d.is_finite() && *d >= 0.0) {
        parts.push(format!("{} km", units.number(dist_m / 1000.0, 1)));
    }
    if let Some(h) = src.height.filter(|h| h.is_finite()) {
        parts.push(format!("{} m", units.number(h, 0)));
    }
    Some(parts.join(" · "))
}

fn format_hhmm(hhmm: &str, clock_12h: bool) -> String {
    if !clock_12h {
        return hhmm.to_string();
    }
    let mut parts = hhmm.split(':');
    let (Some(h), Some(m)) = (
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next(),
    ) else {
        return hhmm.to_string();
    };
    let suffix = if h < 12 { "AM" } else { "PM" };
    let h12 = match h % 12 { 0 => 12, other => other };
    format!("{h12}:{m} {suffix}")
}

pub fn storm_nowcast_text(nc: Option<&StormNowcast>, units: &Units) -> Option<String> {
    let clock = |ts: &DateTime<FixedOffset>| units.clock(ts);
    match nc? {
        StormNowcast::Active { ends_at } => Some(match ends_at {
            Some(end) => tr_fmt("Thunderstorm nearby · until about {time}", &[("time", &clock(end))]),
            None => tr("Thunderstorm in your area"),
        }),
        StormNowcast::Approaching { starts_in_min, ends_at } => {
            let mut text = if *starts_in_min <= 5 {
                tr("Thunderstorm in the next few minutes")
            } else {
                tr_fmt(
                    "Thunderstorm in about {minutes} minutes",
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

struct MoonParts {
    head: String,
    phase_label: String,
    detail_value: String,
    illumination: Option<f64>,
    lit_fraction: f64,
    waxing: bool,
}

fn moon_parts(resp: Option<&SunResponse>, units: &Units) -> MoonParts {
    let phase = resp.and_then(|s| s.moon_phase.as_deref()).unwrap_or("");
    let illumination = resp.and_then(|s| s.moon_illumination);
    // The API reports slightly less than 100 % for a full moon; render it full
    // instead of leaving a thin shadow sliver that looks like a glitch.
    let lit_fraction = if phase == "Full Moon" { 100.0 } else { illumination.unwrap_or(0.0) };

    let phase_name = tr(sun::moon_phase_key(phase));
    let sub_text = match illumination {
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
    let head = if arrow.is_empty() {
        format!("{} · {}", tr("Moon"), sub_text)
    } else {
        format!("{} · {} {}", tr("Moon"), sub_text, arrow)
    };
    MoonParts {
        head,
        phase_label,
        detail_value: if illumination.is_some() {
            format!("{phase_name} · {sub_text}")
        } else {
            phase_name
        },
        illumination,
        lit_fraction,
        waxing: sun::is_waxing(phase),
    }
}

fn moon_detail(parts: &MoonParts) -> MetricDetail {
    MetricDetail {
        kind: MetricKind::Moon,
        value: parts.detail_value.clone(),
        raw: parts.illumination,
        gusts: None,
        dew_point: None,
        sun: None,
        air: None,
        pressure: None,
        pollen: None,
        solar_wm2: None,
        dwd_uv: None,
        uv_peak_time: None,
        biowetter: None,
        fire_danger: None,
        settings: None,
    }
}

/// Moon tile: the card itself is the moon; the lit fraction follows the phase.
fn moon_tile(parts: &MoonParts, units: &Units, parent: &adw::ApplicationWindow) -> gtk::Button {
    let (card, inner) = super::tile_shell();

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let icon = gtk::Image::from_icon_name("moon-symbolic");
    icon.set_pixel_size(18);
    icon.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(&parts.head));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    label.add_css_class("numeric");
    head.append(&icon);
    head.append(&label);

    let name = gtk::Label::new(Some(&parts.phase_label));
    name.add_css_class("title-4");
    name.set_xalign(0.0);
    // Keep the tile on one value line so it does not make the homogeneous
    // FlowBox taller than the other metric tiles.
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_lines(1);
    name.set_max_width_chars(16);

    let detail = moon_detail(parts);
    let units = *units;
    let parent = parent.downgrade();
    let accessible = format!("{}: {}. {}", tr("Moon"), detail.value, tr("Show details"));
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&tr("Show details")));
    card.connect_clicked(move |_| {
        if let Some(parent) = parent.upgrade() {
            details::show(&parent, &detail, units);
        }
    });

    super::set_moon_gradient(
        &card,
        parts.lit_fraction,
        parts.waxing,
        adw::StyleManager::default().is_dark(),
    );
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
        assert_eq!(format_hhmm("13:00", true), "1:00 PM");
        assert_eq!(format_hhmm("13:00", false), "13:00");
    }

    #[test]
    fn storm_nowcast_text_formats_states() {
        let units = test_units(false);
        assert_eq!(storm_nowcast_text(None, &units), None);
        let active = storm_nowcast_text(
            Some(&StormNowcast::Active { ends_at: Some(at("15:10")) }),
            &units,
        ).unwrap();
        assert!(active.contains("15:10"), "{active}");
        let soon = storm_nowcast_text(
            Some(&StormNowcast::Approaching { starts_in_min: 15, ends_at: None }),
            &units,
        ).unwrap();
        assert!(soon.contains("15 minutes"), "{soon}");
    }
}
