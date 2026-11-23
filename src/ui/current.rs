//! "Now" section: current conditions from /current_weather.

use super::{condition_text, section::Section, weather_icon};
use crate::api;
use crate::i18n::{tr, tr_fmt};
use crate::units::Units;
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
    tiles: gtk::FlowBox,
}

impl CurrentSection {
    pub fn new() -> Self {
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
        hero_text.append(&temp_row);
        hero_text.append(&condition);
        hero.append(&hero_text);
        content.append(&hero);

        let tiles = gtk::FlowBox::new();
        tiles.set_selection_mode(gtk::SelectionMode::None);
        tiles.set_min_children_per_line(2);
        tiles.set_max_children_per_line(3);
        tiles.set_row_spacing(8);
        tiles.set_column_spacing(8);
        tiles.set_homogeneous(true);
        content.append(&tiles);

        Self { section, place, stamp, temp, temp_unit, icon, condition, tiles }
    }

    pub fn set_place(&self, name: &str) {
        self.place.set_text(name);
    }

    pub fn update(&self, resp: &api::CurrentResponse, units: &Units) {
        let w = &resp.weather;
        if let Some(ts) = api::parse_ts(&w.timestamp) {
            self.stamp.set_text(&tr_fmt("As of {time}", &[("time", &ts.format("%H:%M").to_string())]));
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

        while let Some(child) = self.tiles.first_child() { self.tiles.remove(&child); }

        let wind = match (w.wind_speed_10, w.wind_direction_10) {
            (Some(s), Some(d)) => Some(format!("{} {}", crate::units::direction(d), units.wind(s))),
            (Some(s), None) => Some(units.wind(s)),
            _ => None,
        };
        self.tile(&tr("Wind"), wind);
        self.tile(&tr("Gusts"), w.wind_gust_speed_10.map(|v| units.wind(v)));
        self.tile(&tr("Pressure"), w.pressure_msl.map(|v| units.pressure(v)));
        self.tile(&tr("Humidity"), w.relative_humidity.map(|v| units.percent(v)));
        self.tile(&tr("Dew point"), w.dew_point.map(|v| units.temperature(v)));
        self.tile(&tr("Visibility"), w.visibility.map(|v| units.visibility(v)));
        self.tile(&tr("Cloud cover"), w.cloud_cover.map(|v| units.percent(v)));
        self.tile(&tr("Precipitation (1 h)"), w.precipitation_60.map(|v| units.precip(v)));
        self.tile(&tr("Sunshine (1 h)"), w.sunshine_60.map(|v| units.minutes(v)));

        self.section.show();
    }

    fn tile(&self, label: &str, value: Option<String>) {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        b.add_css_class("card");
        b.set_margin_top(6); b.set_margin_bottom(6);
        b.set_margin_start(6); b.set_margin_end(6);
        let l = gtk::Label::new(Some(label));
        l.add_css_class("caption");
        l.add_css_class("dim-label");
        l.set_halign(gtk::Align::Start);
        l.set_wrap(true);
        let v = gtk::Label::new(Some(&value.unwrap_or_else(|| "–".into())));
        v.add_css_class("title-4");
        v.set_halign(gtk::Align::Start);
        v.set_wrap(true);
        b.append(&l);
        b.append(&v);
        self.tiles.insert(&b, -1);
    }
}
