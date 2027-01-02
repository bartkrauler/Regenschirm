//! "Now" section: current conditions hero, one-line briefing and metric tiles.
//! The hero sits at the top of the dashboard; the tinted Bento tiles it builds
//! are placed at the very bottom of the window (see window.rs), and pinned
//! metrics become chips in the hero.
//!
//! Render-only: `window_render` feeds a snapshot of `State` into `update` on
//! the GTK main thread and this module builds all widgets synchronously.

use super::details::{self, MetricDetail, MetricKind};
use super::{condition_text, gauges, section::Section, tint, weather_icon};
use crate::air::{AirResponse, AqiLevel, UvLevel, aqhi_level, aqhi_to_european_aqi, format_aqhi_summary};
use crate::api;
use crate::avalanche::{self, AvalancheReport};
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
use chrono::Timelike;
use gtk::prelude::*;
use crate::units::{duration, format_hhmm};
use regenschirm_core::viewmodel::{self, BriefingLevel, BriefingModel, BriefingTarget};
pub use regenschirm_core::viewmodel::nowcast_text;
#[cfg(test)]
pub use regenschirm_core::viewmodel::storm_nowcast_text;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Widgets and per-tile detail snapshots owned by the "Now" section.
#[derive(Clone)]
pub struct CurrentSection {
    pub section: Section,
    /// Weather column and pinned favourites; stacked on narrow windows.
    pub hero_columns: gtk::Box,
    stamp: gtk::Label,
    station: gtk::Label,
    temp: gtk::Label,
    temp_unit: gtk::Label,
    icon: gtk::Image,
    condition: gtk::Label,
    high_low: gtk::Label,
    feels_like: gtk::Label,
    climate_line: gtk::Label,
    briefing_btn: gtk::Button,
    briefing_label: gtk::Label,
    briefing_target: Rc<Cell<Option<BriefingTarget>>>,
    metric_details: Rc<RefCell<HashMap<MetricKind, MetricDetail>>>,
    provider: Rc<Cell<Option<regenschirm_core::provider::ProviderId>>>,
    units: Rc<Cell<Option<Units>>>,
    pinned_row: gtk::FlowBox,
    pub tiles: gtk::FlowBox,
    parent: glib::WeakRef<adw::ApplicationWindow>,
}

impl CurrentSection {
    pub fn new(parent: &adw::ApplicationWindow) -> Self {
        let section = Section::new("");

        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("hero-open");

        // The place stays in the header bar; the hero only repeats the station
        // and observation time above the temperature.
        let stamp = gtk::Label::new(None);
        stamp.add_css_class("dim-label");
        stamp.add_css_class("caption");
        stamp.add_css_class("numeric");
        stamp.set_halign(gtk::Align::End);

        let station = gtk::Label::new(None);
        station.add_css_class("caption");
        station.add_css_class("dim-label");
        station.set_halign(gtk::Align::Start);
        station.set_hexpand(true);
        station.set_ellipsize(gtk::pango::EllipsizeMode::End);
        station.set_visible(false);
        let meta = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        meta.append(&station);
        meta.append(&stamp);
        card.append(&meta);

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
        let climate_line = gtk::Label::new(None);
        climate_line.set_halign(gtk::Align::Start);
        climate_line.add_css_class("caption");
        climate_line.add_css_class("dim-label");
        climate_line.set_visible(false);
        hero_text.append(&temp_row);
        hero_text.append(&condition);
        hero_text.append(&high_low);
        hero_text.append(&feels_like);
        hero_text.append(&climate_line);
        hero.append(&hero_text);
        left.append(&hero);

        // One briefing pill is the primary entry point; it routes to warnings,
        // radar, the matching metric detail or the DWD report.
        let briefing_btn = gtk::Button::new();
        briefing_btn.add_css_class("briefing-pill");
        briefing_btn.set_halign(gtk::Align::Start);
        briefing_btn.set_visible(false);
        let briefing_inner = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        let briefing_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
        briefing_icon.set_pixel_size(16);
        briefing_icon.set_valign(gtk::Align::Center);
        let briefing_label = gtk::Label::new(None);
        briefing_label.add_css_class("caption");
        briefing_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let briefing_chevron = gtk::Image::from_icon_name("go-next-symbolic");
        briefing_chevron.add_css_class("dim-label");
        briefing_chevron.set_pixel_size(14);
        briefing_inner.append(&briefing_icon);
        briefing_inner.append(&briefing_label);
        briefing_inner.append(&briefing_chevron);
        briefing_btn.set_child(Some(&briefing_inner));
        left.append(&briefing_btn);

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
        section.content.append(&card);

        let tiles = gtk::FlowBox::new();
        tiles.set_selection_mode(gtk::SelectionMode::None);
        tiles.set_min_children_per_line(2);
        tiles.set_max_children_per_line(3);
        tiles.set_row_spacing(8);
        tiles.set_column_spacing(8);
        tiles.set_homogeneous(true);

        Self {
            section, hero_columns, stamp, station, temp, temp_unit, icon, condition,
            high_low, feels_like, climate_line, briefing_btn, briefing_label,
            briefing_target: Rc::new(Cell::new(None)),
            metric_details: Rc::new(RefCell::new(HashMap::new())),
            provider: Rc::new(Cell::new(None)),
            units: Rc::new(Cell::new(None)),
            pinned_row, tiles, parent: parent.downgrade(),
        }
    }

    pub fn set_provider(&self, id: Option<regenschirm_core::provider::ProviderId>) {
        self.provider.set(id);
    }

    /// Wire the briefing pill click to the window's navigation handler; returns
    /// the handler id so destroy cleanup can disconnect it.
    pub fn connect_briefing_clicked(&self, f: impl Fn(BriefingTarget) + 'static) -> glib::SignalHandlerId {
        let target = self.briefing_target.clone();
        self.briefing_btn.connect_clicked(move |_| {
            if let Some(target) = target.get() {
                f(target);
            }
        })
    }

    /// Let the window's destroy handler break the button -> Ctx cycle.
    pub fn disconnect_briefing(&self, id: glib::SignalHandlerId) {
        self.briefing_btn.disconnect(id);
    }

    /// Store the destination behind the briefing pill and update its text/tint.
    fn set_briefing(&self, model: Option<&BriefingModel>) {
        let Some(model) = model else {
            self.briefing_link(None);
            self.briefing_btn.set_visible(false);
            return;
        };
        self.briefing_label.set_text(&model.text);
        self.briefing_btn.remove_css_class("briefing-civil");
        if model.level == BriefingLevel::CivilAlert {
            self.briefing_btn.add_css_class("briefing-civil");
        }
        self.briefing_btn.set_tooltip_text(Some(&model.text));
        self.briefing_btn.update_property(&[gtk::accessible::Property::Label(&format!(
            "{}. {}",
            model.text,
            tr("Show details")
        ))]);
        self.briefing_link(Some(model.target));
        self.briefing_btn.set_visible(true);
    }

    fn briefing_link(&self, target: Option<BriefingTarget>) {
        self.briefing_target.set(target);
    }

    pub fn clear_briefing(&self) {
        self.briefing_link(None);
        self.briefing_btn.set_visible(false);
    }

    /// Open the detail dialog the briefing pill points at.
    pub fn show_metric(&self, kind: MetricKind) {
        let detail = self.metric_details.borrow().get(&kind).cloned();
        let (Some(parent), Some(detail), Some(units)) =
            (self.parent.upgrade(), detail, self.units.get())
        else {
            return;
        };
        if let Some(url) = detail_link_url(&detail) {
            launch_uri(&parent, &url);
        } else {
            details::show(&parent, &detail, units);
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
        flood: Option<&crate::flood::FloodReport>,
        aurora: Option<&regenschirm_core::aurora::AuroraReport>,
        avalanche: Option<&AvalancheReport>,
        climate_line: Option<&str>,
        today: Option<(f64, f64)>,
        place_today: chrono::NaiveDate,
        pollen_filter: &[PollenKind],
        alerts: Option<&api::AlertsResponse>,
        rain: Option<&Nowcast>,
        storm: Option<&StormNowcast>,
        report_headline: Option<&str>,
        settings: &Settings,
        units: &Units,
    ) {
        self.clear_tiles();
        self.metric_details.borrow_mut().clear();
        // Tiles are rebuilt wholesale on every refresh; each click handler keeps
        // its own MetricDetail snapshot so open details stay valid afterwards.
        self.units.set(Some(*units));
        let w = &resp.weather;
        let solar_wm2 = w.solar_60.filter(|v| v.is_finite() && *v >= 0.0).map(|kwh| kwh * 1000.0);
        let (today_local, uv_peak_val, uv_peak_time) =
            self.update_hero(resp, air, dwd_uv, today, place_today, units, climate_line);
        let now_local = chrono::Local::now();
        let parent = self.parent.upgrade();
        let filter_keys: Vec<String> = pollen_filter.iter().map(|kind| kind.as_key().to_string()).collect();
        let model = viewmodel::briefing(&viewmodel::BriefingInputs {
            alerts,
            storm,
            rain,
            gust_kmh: w.wind_gust_speed_10,
            uv_index: uv_peak_val.map(|p| p as f64).or_else(|| air.and_then(|a| a.current.uv_index)),
            pollen: pollen_report,
            pollen_filter: &filter_keys,
            aqi: air.and_then(|a| a.current.european_aqi),
            report_headline,
            now: chrono::Utc::now(),
            units,
        });
        self.set_briefing(model.as_ref());

        let hidden = settings.strv("hidden-tiles");
        let pinned: Vec<MetricKind> = settings
            .strv("pinned-tiles")
            .iter()
            .filter_map(|key| MetricKind::from_key(key))
            .filter(|kind| !hidden.iter().any(|key| key == kind.as_key()))
            .take(4)
            .collect();

        let detail_store = self.metric_details.clone();
        let make_detail = |kind: MetricKind, value: String, raw: Option<f64>| {
            let detail = MetricDetail {
                kind,
                value,
                raw,
                gusts: (kind == MetricKind::Wind).then_some(w.wind_gust_speed_10).flatten(),
                dew_point: (kind == MetricKind::Humidity).then_some(w.dew_point).flatten(),
                sun: (kind == MetricKind::Sun).then(|| sun_resp.cloned()).flatten(),
                air: (kind == MetricKind::AirQuality).then(|| air.map(|a| a.current.clone())).flatten(),
                air_source: (kind == MetricKind::AirQuality)
                    .then(|| air.and_then(|a| a.source.clone()))
                    .flatten(),
                pressure: pressure.cloned(),
                pollen: pollen_report.cloned(),
                solar_wm2: (kind == MetricKind::Sunshine).then_some(solar_wm2).flatten(),
                dwd_uv: (kind == MetricKind::UvIndex).then(|| dwd_uv.cloned()).flatten(),
                uv_peak_time: (kind == MetricKind::UvIndex).then(|| uv_peak_time.clone()).flatten(),
                biowetter: (kind == MetricKind::Biowetter).then(|| bio.cloned()).flatten(),
                fire_danger: (kind == MetricKind::FireDanger).then(|| fire.cloned()).flatten(),
                flood: (kind == MetricKind::Flood).then(|| flood.cloned()).flatten(),
                aurora: (kind == MetricKind::Aurora).then(|| aurora.cloned()).flatten(),
                avalanche: (kind == MetricKind::Avalanche).then(|| avalanche.cloned()).flatten(),
                place_today: Some(today_local),
                provider: self.provider.get(),
                settings: Some(settings.clone()),
            };
            detail_store.borrow_mut().insert(kind, detail.clone());
            detail
        };

        // Hidden metrics are skipped; pinned kinds become hero chips instead of
        // bottom tiles, and both paths get the right-click pin menu.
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
                let title = report_title(kind, detail.avalanche.as_ref());
                let action = if detail_link_url(&detail).is_some() {
                    tr("Open official bulletin ↗")
                } else {
                    tr("Show details")
                };
                let full = format!("{title} · {chip_text}. {action}");
                let chip = super::pinned_chip(kind.icon(), chip_text);
                chip.set_tooltip_text(Some(&full));
                chip.update_property(&[gtk::accessible::Property::Label(&full)]);
                chip.connect_clicked(move |_| {
                    if let Some(parent) = weak.upgrade() {
                        if let Some(url) = detail_link_url(&detail) {
                            launch_uri(&parent, &url);
                        } else {
                            details::show(&parent, &detail, units);
                        }
                    }
                });
                attach_pin_menu(&chip, kind, settings);
                self.pinned_row.insert(&chip, -1);
            } else {
                let Some(parent) = parent.as_ref() else { return; };
                let card = build_card(parent, detail, units);
                attach_pin_menu(&card, kind, settings);
                self.tiles.insert(&card, -1);
            }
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
                bento_card(MetricKind::Wind, w.wind_speed_10.and_then(tint::wind), &body, parent, detail, units)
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
                bento_card(MetricKind::Humidity, tint::humidity(rh), &body, parent, detail, units)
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
                bento_card(MetricKind::UvIndex, uv_lvl.map(tint::uv), &body, parent, detail, units)
            });
        }

        // Air quality: official Canadian AQHI when present, otherwise EU AQI.
        let aqi_tile = if let Some(aqhi) = a.and_then(|a| a.aqhi) {
            let (_, lvl) = aqhi_level(aqhi);
            Some((format_aqhi_summary(aqhi), aqhi, lvl, aqhi_to_european_aqi(aqhi)))
        } else {
            a.and_then(|a| a.european_aqi).map(|raw| {
                let v = raw.round();
                let lvl = AqiLevel::from_aqi(v);
                (format!("{} · {}", units.number(v, 0), tr(lvl.key())), v, lvl, v)
            })
        };
        if let Some((value, raw, lvl, bar)) = aqi_tile {
            let detail = make_detail(MetricKind::AirQuality, value.clone(), Some(raw));
            pin_or_place(MetricKind::AirQuality, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, None));
                body.append(&gauges::aqi_bar(bar));
                bento_card(MetricKind::AirQuality, Some(tint::aqi(lvl)), &body, parent, detail, units)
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
                bento_card(MetricKind::Sun, Some(regenschirm_core::tone::sun(regenschirm_core::sun::is_daytime(s, chrono::Utc::now()))), &body, parent, detail, units)
            });
        }

        // ---- Secondary atmospheric, health & hazard cards ----
        // Visibility: band label + receding horizon fading into haze.
        if let Some(vis) = w.visibility {
            let value = units.visibility(vis);
            let sub = regenschirm_core::viewmodel::visibility_label(vis);
            let accent = match tint::visibility(vis) {
                Some(tint::GREEN) => (0.13, 0.77, 0.37),
                Some(tint::YELLOW) => (0.98, 0.75, 0.14),
                Some(tint::ORANGE) => (0.98, 0.45, 0.09),
                _ => (0.94, 0.27, 0.27),
            };
            let detail = make_detail(MetricKind::Visibility, value.clone(), Some(vis));
            pin_or_place(MetricKind::Visibility, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, Some(&sub)));
                body.append(&gauges::visibility_horizon(vis, accent));
                bento_card(MetricKind::Visibility, tint::visibility(vis), &body, parent, detail, units)
            });
        }
        // Cloud cover: band label + day/night sky with the cloud deck from the right.
        if let Some(cc) = w.cloud_cover {
            let value = units.percent(cc);
            let sub = regenschirm_core::viewmodel::cloud_cover_label(cc);
            let is_day = sun_resp
                .map(|s| regenschirm_core::sun::is_daytime(s, chrono::Utc::now()))
                .unwrap_or(true);
            let detail = make_detail(MetricKind::CloudCover, value.clone(), Some(cc));
            pin_or_place(MetricKind::CloudCover, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, Some(&sub)));
                body.append(&gauges::cloud_sky_bar(cc, is_day));
                bento_card(MetricKind::CloudCover, tint::cloud_cover(cc).as_deref(), &body, parent, detail, units)
            });
        }
        // Precipitation: band label + logarithmic rain meter.
        if let Some(mm) = w.precipitation_60 {
            let value = units.precip(mm);
            let sub = regenschirm_core::viewmodel::precipitation_label(mm);
            let detail = make_detail(MetricKind::Precipitation, value.clone(), Some(mm));
            pin_or_place(MetricKind::Precipitation, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, Some(&sub)));
                body.append(&gauges::precipitation_meter(mm));
                bento_card(MetricKind::Precipitation, tint::precipitation(mm).as_deref(), &body, parent, detail, units)
            });
        }

        // Sunshine: band label + gold fill bar with quarter-hour ticks.
        if let Some(minutes) = w.sunshine_60 {
            let value = units.minutes(minutes);
            let sub = regenschirm_core::viewmodel::sunshine_label(minutes);
            let detail = make_detail(MetricKind::Sunshine, value.clone(), Some(minutes));
            pin_or_place(MetricKind::Sunshine, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, Some(&sub)));
                body.append(&gauges::sunshine_bar(minutes));
                bento_card(MetricKind::Sunshine, tint::sunshine(minutes).as_deref(), &body, parent, detail, units)
            });
        }

        // Pollen: hazard band + six-step scale.
        if let Some(report) = pollen_report {
            const STEPS: [(f64, f64, f64); 6] = [
                (0.98, 0.75, 0.14), (0.98, 0.75, 0.14),
                (0.98, 0.45, 0.09), (0.98, 0.45, 0.09),
                (0.94, 0.27, 0.27), (0.94, 0.27, 0.27),
            ];
            let (value, level) = match report.highest_today_filtered(pollen_filter) {
                Some((kind, level)) => (format!("{} · {}", kind.label(), level.label()), Some(level)),
                None if report.has_today_data_filtered(pollen_filter) => (tr("No load"), None),
                None => (tr("No data"), None),
            };
            let active = level.map(|l| l as i32 as usize).unwrap_or(0);
            let detail = make_detail(MetricKind::Pollen, value.clone(), level.map(|l| l as i32 as f64));
            pin_or_place(MetricKind::Pollen, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, None));
                body.append(&gauges::step_scale(active, &STEPS));
                bento_card(MetricKind::Pollen, level.and_then(tint::pollen), &body, parent, detail, units)
            });
        }

        // Bioweather: hazard band + three-step scale.
        if let Some(bio_rep) = bio {
            const STEPS: [(f64, f64, f64); 3] = [
                (0.13, 0.77, 0.37), (0.98, 0.75, 0.14), (0.98, 0.45, 0.09),
            ];
            if let Some((eff, level)) = bio_rep.highest_for(today_local, now_local.hour()) {
                let text = format!("{} · {}", biowetter::tile_effect_name(&eff.name), level.label());
                let active = match level {
                    crate::biowetter::BioLevel::Positive | crate::biowetter::BioLevel::None => 1,
                    crate::biowetter::BioLevel::Low => 2,
                    crate::biowetter::BioLevel::High => 3,
                };
                let detail = make_detail(MetricKind::Biowetter, text.clone(), Some(level as i32 as f64));
                pin_or_place(MetricKind::Biowetter, &text, detail, &|parent, detail, units| {
                    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                    body.append(&value_column(&detail.value, None));
                    body.append(&gauges::step_scale(active, &STEPS));
                    bento_card(MetricKind::Biowetter, tint::biowetter(level), &body, parent, detail, units)
                });
            }
        }

        // Forest fire danger: five-step scale (shown from level 3).
        if let Some(fire_rep) = fire {
            const STEPS: [(f64, f64, f64); 5] = [
                (0.13, 0.77, 0.37), (0.52, 0.80, 0.09),
                (0.98, 0.75, 0.14), (0.98, 0.45, 0.09), (0.94, 0.27, 0.27),
            ];
            if let Some(level) = fire_rep.peak_today(today_local).filter(|&l| l >= 3) {
                let grass = fire_rep.grassland_leads_today(today_local);
                let text = format!("{level} · {}", fire_danger::level_label(level));
                let chip_text = if grass {
                    format!("{text} · {}", tr("Grassland (GLFI)"))
                } else {
                    text.clone()
                };
                let detail = make_detail(MetricKind::FireDanger, text, Some(level as f64));
                pin_or_place(MetricKind::FireDanger, &chip_text, detail, &move |parent, detail, units| {
                    let sub = grass.then(|| tr("Grassland (GLFI)"));
                    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                    body.append(&value_column(&detail.value, sub.as_deref()));
                    body.append(&gauges::step_scale(level as usize, &STEPS));
                    let accessible = sub.as_deref().map(|s| {
                        format!("{}: {} · {s}. {}", MetricKind::FireDanger.title(), detail.value, tr("Show details"))
                    });
                    let card = bento_card(MetricKind::FireDanger, tint::fire_danger(level), &body, parent, detail, units);
                    if let Some(label) = accessible {
                        card.update_property(&[gtk::accessible::Property::Label(&label)]);
                    }
                    card
                });
            }
        }

        // Avalanche / landslide bulletin (CA, NO) or Alpine link-only tile.
        if let Some(report) = avalanche {
            const AVALANCHE_STEPS: [(f64, f64, f64); 5] = [
                (0.13, 0.77, 0.37), (0.98, 0.75, 0.14),
                (0.98, 0.45, 0.09), (0.94, 0.27, 0.27), (0.55, 0.36, 0.96),
            ];
            const LANDSLIDE_STEPS: [(f64, f64, f64); 4] = [
                (0.13, 0.77, 0.37), (0.98, 0.75, 0.14),
                (0.98, 0.45, 0.09), (0.94, 0.27, 0.27),
            ];
            match report {
                AvalancheReport::LinkOnly { service_name, .. } => {
                    let value = format!("{service_name} ↗");
                    let sub = tr("Official avalanche bulletin");
                    let detail = make_detail(MetricKind::Avalanche, value.clone(), None);
                    pin_or_place(MetricKind::Avalanche, &value, detail, &|parent, detail, units| {
                        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                        body.append(&value_column(&detail.value, Some(&sub)));
                        bento_card(MetricKind::Avalanche, None, &body, parent, detail, units)
                    });
                }
                AvalancheReport::Detailed(detailed) => {
                    if let Some(av) = &detailed.avalanche {
                        let level = av.level;
                        let value = format!("{level} · {}", avalanche::level_label(level));
                        let sub = if let Some(ls) = detailed.landslide.as_ref().filter(|l| l.level >= 2) {
                            Some(format!(
                                "{}: {} · {}",
                                tr("Landslide"),
                                ls.level,
                                avalanche::landslide_level_label(ls.level),
                            ))
                        } else if let Some(problem) = av.problems.first() {
                            Some(avalanche::format_problem_name(&problem.name))
                        } else if !av.region.is_empty() {
                            Some(av.region.clone())
                        } else {
                            None
                        };
                        let max_level = detailed
                            .landslide
                            .as_ref()
                            .map(|l| l.level)
                            .unwrap_or(0)
                            .max(level);
                        let detail = make_detail(MetricKind::Avalanche, value.clone(), Some(level as f64));
                        pin_or_place(MetricKind::Avalanche, &value, detail, &|parent, detail, units| {
                            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                            body.append(&value_column(&detail.value, sub.as_deref()));
                            body.append(&gauges::step_scale(level as usize, &AVALANCHE_STEPS));
                            bento_card(MetricKind::Avalanche, tint::avalanche(max_level), &body, parent, detail, units)
                        });
                    } else if let Some(ls) = &detailed.landslide {
                        let level = ls.level;
                        let value = format!("{level} · {}", avalanche::landslide_level_label(level));
                        let sub = if ls.danger_type.is_empty() { None } else { Some(ls.danger_type.clone()) };
                        let detail = make_detail(MetricKind::Avalanche, value.clone(), Some(level as f64));
                        pin_or_place(MetricKind::Avalanche, &value, detail, &|parent, detail, units| {
                            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                            body.append(&value_column(&detail.value, sub.as_deref()));
                            body.append(&gauges::step_scale(level as usize, &LANDSLIDE_STEPS));
                            bento_card(MetricKind::Avalanche, tint::landslide(level), &body, parent, detail, units)
                        });
                    }
                }
            }
        }

        // River level: only present while the nearest gauge is high.
        if let Some(report) = flood {
            let text = report.format_level(units);
            let chip_text = format!("{} · {}", report.station, report.water);
            let detail = make_detail(MetricKind::Flood, text.clone(), Some(report.level));
            let chip = chip_text.clone();
            pin_or_place(MetricKind::Flood, &chip_text, detail, &move |parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, None));
                let caption = gtk::Label::new(Some(&chip));
                caption.add_css_class("caption");
                caption.add_css_class("dim-label");
                body.append(&caption);
                bento_card(MetricKind::Flood, Some(regenschirm_core::tone::ORANGE), &body, parent, detail, units)
            });
        }

        // Aurora: contextual, only visible when the combined score is relevant.
        if let Some(report) = aurora.filter(|r| r.relevant()) {
            let value = units.percent(report.score as f64);
            let sub = report
                .kp_now
                .map(|k| format!("Kp {:.1}", k))
                .or_else(|| report.probability.map(|p| units.percent(p)));
            let detail = make_detail(MetricKind::Aurora, value.clone(), Some(report.score as f64));
            pin_or_place(MetricKind::Aurora, &value, detail, &|parent, detail, units| {
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                body.append(&value_column(&detail.value, sub.as_deref()));
                body.append(&gauges::horizontal_meter(
                    report.score as f64 / 100.0,
                    (0.55, 0.36, 0.96),
                    None,
                ));
                bento_card(
                    MetricKind::Aurora,
                    regenschirm_core::tone::aurora(report.score),
                    &body,
                    parent,
                    detail,
                    units,
                )
            });
        }

        // Moon last: its card uses a generated phase gradient instead of a CSS tint.
        if sun_resp.map(|s| s.moon_phase.is_some() || s.moon_illumination.is_some()).unwrap_or(false) {
            let parts = moon_parts(sun_resp, units);
            let detail = moon_detail(&parts, settings);
            let prefix = format!("{} · ", tr("Moon"));
            let chip_text = parts.head.strip_prefix(&prefix).unwrap_or(&parts.head);
            pin_or_place(MetricKind::Moon, chip_text, detail, &|parent, _detail, units| {
                moon_tile(&parts, &units, settings, parent)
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
        place_today: chrono::NaiveDate,
        units: &Units,
        climate_line: Option<&str>,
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
        match climate_line.filter(|line| !line.is_empty()) {
            Some(line) => {
                self.climate_line.set_text(line);
                self.climate_line.set_visible(true);
            }
            None => self.climate_line.set_visible(false),
        }

        let today_local = place_today;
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
    let (card, inner) = super::tile_shell(tint);
    let title = report_title(kind, detail.avalanche.as_ref());
    inner.append(&super::tile_header(kind.icon(), &title, tint));
    inner.append(body);
    let action = if detail_link_url(&detail).is_some() {
        tr("Open official bulletin ↗")
    } else {
        tr("Show details")
    };
    let accessible = format!("{title}: {}. {}", detail.value, action);
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&action));
    let parent = parent.downgrade();
    card.connect_clicked(move |_| {
        if let Some(parent) = parent.upgrade() {
            if let Some(url) = detail_link_url(&detail) {
                launch_uri(&parent, &url);
            } else {
                details::show(&parent, &detail, units);
            }
        }
    });
    card
}

fn report_title(kind: MetricKind, report: Option<&AvalancheReport>) -> String {
    if kind == MetricKind::Avalanche && report.is_some_and(|r| r.is_landslide_only()) {
        tr("Landslide")
    } else {
        kind.title()
    }
}

fn detail_link_url(detail: &MetricDetail) -> Option<String> {
    match detail.avalanche.as_ref()? {
        AvalancheReport::LinkOnly { url, .. } => Some(url.clone()),
        AvalancheReport::Detailed(_) => None,
    }
}

fn launch_uri(parent: &adw::ApplicationWindow, url: &str) {
    gtk::UriLauncher::new(url).launch(Some(parent), gio::Cancellable::NONE, |_| {});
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


/// Clock time in the API's timezone, or an en dash.
fn clock(ts: &str, units: &Units) -> String {
    api::parse_ts(ts)
        .map(|t| units.clock(&t))
        .unwrap_or_else(|| "–".into())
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

fn moon_detail(parts: &MoonParts, settings: &Settings) -> MetricDetail {
    MetricDetail {
        kind: MetricKind::Moon,
        value: parts.detail_value.clone(),
        raw: parts.illumination,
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
        settings: Some(settings.clone()),
    }
}

/// Moon tile: the card itself is the moon; the lit fraction follows the phase.
fn moon_tile(
    parts: &MoonParts,
    units: &Units,
    settings: &Settings,
    parent: &adw::ApplicationWindow,
) -> gtk::Button {
    let (card, inner) = super::tile_shell(None);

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

    let detail = moon_detail(parts, settings);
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

/// Right-click menu on any tile or pinned chip: pin/unpin the metric.
fn attach_pin_menu(widget: &impl IsA<gtk::Widget>, kind: MetricKind, settings: &Settings) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(3);
    // Weak target: the gesture belongs to the tile, so a strong capture would
    // make every rebuild keep the old tile subtree alive forever.
    let target = widget.clone().upcast::<gtk::Widget>().downgrade();
    let settings = settings.clone();
    gesture.connect_pressed(move |_, _, x, y| {
        let Some(target) = target.upgrade() else { return };
        let pinned = settings.strv("pinned-tiles").iter().any(|k| k == kind.as_key());
        let popover = Rc::new(gtk::Popover::new());
        popover.set_parent(&target);
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.set_has_arrow(false);
        let btn = gtk::Button::new();
        btn.add_css_class("flat");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Image::from_icon_name("view-pin-symbolic"));
        row.append(&gtk::Label::new(Some(&tr(if pinned {
            "Unpin"
        } else {
            "Pin to the top"
        }))));
        btn.set_child(Some(&row));
        popover.set_child(Some(&btn));
        btn.connect_clicked({
            let popover = Rc::downgrade(&popover);
            let settings = settings.clone();
            move |_| {
                let Some(popover) = popover.upgrade() else { return };
                popover.popdown();
                if popover.parent().is_some() {
                    popover.unparent();
                }
                let mut app = settings.app_settings();
                app.toggle_tile_pin(kind.as_key());
                settings.set_strv("pinned-tiles", &app.pinned_tiles);
            }
        });
        popover.connect_closed(|p| {
            if p.parent().is_some() {
                p.unparent();
            }
        });
        popover.popup();
    });
    widget.add_controller(gesture);
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset};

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
