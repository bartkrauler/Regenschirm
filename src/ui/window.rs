//! Main window: one scrollable page with all five sections, plus the logic
//! that resolves the location, fetches data and keeps it fresh.

use super::alerts::AlertsSection;
use super::current::CurrentSection;
use super::daily::DailySection;
use super::hourly::HourlySection;
use super::map::MapSection;
use super::settings_window;
use crate::api;
use crate::i18n::tr;
use crate::location;
use crate::radar;
use crate::settings::Settings;
use crate::units::Units;
use adw::prelude::*;
use chrono::Timelike;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

struct State {
    lat: f64,
    lon: f64,
    place: String,
    have_location: bool,
    units: Units,
    tz: String,
    current: Option<api::CurrentResponse>,
    weather: Option<api::WeatherResponse>,
    alerts: Option<api::AlertsResponse>,
    t_current: Option<Instant>,
    t_weather: Option<Instant>,
    t_alerts: Option<Instant>,
    t_radar: Option<Instant>,
}

#[derive(Clone)]
struct Ctx {
    state: Rc<RefCell<State>>,
    settings: Settings,
    current: CurrentSection,
    hourly: HourlySection,
    daily: DailySection,
    alerts: AlertsSection,
    map: MapSection,
    win: adw::ApplicationWindow,
    city_label: gtk::Label,
    toast: adw::ToastOverlay,
    debounce: Rc<Cell<u64>>,
}

pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let settings = Settings::new();
    let units = Units::from_settings(&settings);
    let tz = {
        let id = glib::TimeZone::local().identifier().to_string();
        if id.is_empty() { "Etc/UTC".to_string() } else { id }
    };

    let win = adw::ApplicationWindow::new(app);
    win.set_title(Some("Regenschirm"));
    win.set_default_size(960, 800);
    win.set_size_request(360, 320);

    let header = adw::HeaderBar::new();
    let city_label = gtk::Label::new(Some(&tr("My location")));
    city_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    city_label.set_max_width_chars(18);
    let city_icon = gtk::Image::from_icon_name("mark-location-symbolic");
    let city_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    city_box.append(&city_icon);
    city_box.append(&city_label);
    let city_btn = gtk::MenuButton::new();
    city_btn.add_css_class("flat");
    city_btn.set_tooltip_text(Some(&tr("Choose location")));
    city_btn.set_child(Some(&city_box));
    let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some(&tr("Refresh")));
    let settings_btn = gtk::Button::from_icon_name("emblem-system-symbolic");
    settings_btn.set_tooltip_text(Some(&tr("Settings")));
    header.pack_start(&city_btn);
    header.pack_start(&refresh_btn);
    header.pack_end(&settings_btn);

    let current = CurrentSection::new();
    let hourly = HourlySection::new(units);
    let daily = DailySection::new();
    let alerts = AlertsSection::new();
    let map = MapSection::new(&settings.string("tile-url"));
    map.set_autoplay(settings.boolean("autoplay"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.append(&current.section.root);
    content.append(&hourly.section.root);
    content.append(&daily.section.root);
    content.append(&alerts.section.root);
    content.append(&map.section.root);
    let footer = gtk::Label::new(Some(&tr("Data: Deutscher Wetterdienst (DWD) via Bright Sky")));
    footer.add_css_class("caption");
    footer.add_css_class("dim-label");
    footer.set_wrap(true);
    footer.set_halign(gtk::Align::Start);
    content.append(&footer);

    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(720);
    clamp.set_tightening_threshold(560);
    clamp.set_child(Some(&content));

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_hscrollbar_policy(gtk::PolicyType::Never);
    scrolled.set_child(Some(&clamp));

    let toast = adw::ToastOverlay::new();
    toast.set_child(Some(&scrolled));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toast));
    win.set_content(Some(&toolbar));

    let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 500sp").unwrap());
    bp.add_setter(map.map_widget(), "height-request", Some(&glib::Value::from(300)));
    bp.add_setter(&header, "show-title", Some(&glib::Value::from(false)));
    bp.add_setter(&city_label, "max-width-chars", Some(&glib::Value::from(12)));
    win.add_breakpoint(bp);

    apply_color_scheme(&settings);
    {
        let map = map.clone();
        let mgr = adw::StyleManager::default();
        map.set_dark(mgr.is_dark());
        mgr.connect_dark_notify(move |mgr| map.set_dark(mgr.is_dark()));
    }

    let ctx = Ctx {
        state: Rc::new(RefCell::new(State {
            lat: 0.0, lon: 0.0, place: tr("My location"), have_location: false,
            units, tz, current: None, weather: None, alerts: None,
            t_current: None, t_weather: None, t_alerts: None, t_radar: None,
        })),
        settings: settings.clone(),
        current, hourly, daily, alerts, map,
        win: win.clone(),
        city_label: city_label.clone(),
        toast: toast.clone(),
        debounce: Rc::new(Cell::new(0)),
    };

    {
        let c = ctx.clone();
        let on_auto = { let c = c.clone(); move || c.use_my_location() };
        let on_city = { let c = c.clone(); move || c.schedule_resolve() };
        city_btn.set_popover(Some(&location_popover(&settings, on_auto, on_city)));
    }

    {
        let c = ctx.clone();
        settings_btn.connect_clicked(move |_| c.open_settings());
    }
    {
        let c = ctx.clone();
        refresh_btn.connect_clicked(move |_| c.refresh_all());
    }
    {
        let c = ctx.clone();
        settings.raw().connect_changed(None, move |_, key| {
            if key.starts_with("unit-") {
                let units = Units::from_settings(&c.settings);
                c.state.borrow_mut().units = units;
                c.render_all();
            } else if key == "color-scheme" {
                apply_color_scheme(&c.settings);
            } else if key == "autoplay" {
                c.map.set_autoplay(c.settings.boolean("autoplay"));
            }
        });
    }

    glib::timeout_add_seconds_local(60, {
        let c = ctx.clone();
        move || { c.check_ttl(); glib::ControlFlow::Continue }
    });

    ctx.resolve_location();

    win
}

fn location_popover(
    settings: &Settings,
    on_auto: impl Fn() + 'static,
    on_city: impl Fn() + 'static,
) -> gtk::Popover {
    let on_auto = Rc::new(on_auto);
    let on_city = Rc::new(on_city);
    let popover = gtk::Popover::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_size_request(300, -1);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);

    let entry = gtk::SearchEntry::new();
    entry.set_placeholder_text(Some(&tr("Search city")));
    content.append(&entry);

    let results = gtk::ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::None);
    results.add_css_class("boxed-list");
    results.set_visible(false);
    content.append(&results);

    let auto = gtk::Button::with_label(&tr("Use my location"));
    auto.add_css_class("flat");
    auto.set_halign(gtk::Align::Start);
    content.append(&auto);
    popover.set_child(Some(&content));

    {
        let s = settings.clone();
        let lang = if settings.string("language") == "de" { "de" } else { "en" };
        let results = results.clone();
        let popover = popover.clone();
        entry.connect_activate(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let s = s.clone();
            let popover = popover.clone();
            let on_city = on_city.clone();
            super::location_picker::search_into(query, lang, &results, move |p| {
                s.set_string("city-name", &p.name);
                s.set_double("city-lat", p.lat);
                s.set_double("city-lon", p.lon);
                s.set_string("location-mode", "city");
                on_city();
                popover.popdown();
            });
        });
    }
    {
        let popover = popover.clone();
        auto.connect_clicked(move |_| {
            on_auto();
            popover.popdown();
        });
    }
    popover
}

fn apply_color_scheme(settings: &Settings) {
    let mgr = adw::StyleManager::default();
    mgr.set_color_scheme(match settings.string("color-scheme").as_str() {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

impl Ctx {
    fn open_settings(&self) {
        let c = self.clone();
        settings_window::build(&self.settings, &self.win, move || c.schedule_resolve()).present();
    }

    fn toast(&self, msg: &str) {
        self.toast.add_toast(adw::Toast::new(msg));
    }

    fn schedule_resolve(&self) {
        let generation = self.debounce.get() + 1;
        self.debounce.set(generation);
        let c = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            if c.debounce.get() == generation { c.resolve_location(); }
        });
    }

    fn resolve_location(&self) {
        self.locate(false);
    }

    fn use_my_location(&self) {
        self.settings.set_string("location-mode", "auto");
        self.city_label.set_text(&tr("Locating…"));
        self.locate(true);
    }

    fn locate(&self, explicit: bool) {
        let mode = self.settings.string("location-mode");
        let name = self.settings.string("city-name");
        let lat = self.settings.double("city-lat");
        let lon = self.settings.double("city-lon");
        if mode == "city" && (!name.is_empty() || lat != 0.0 || lon != 0.0) {
            let place = if name.is_empty() { tr("My location") } else { name };
            self.set_location(lat, lon, place);
            return;
        }
        let c = self.clone();
        location::locate_async(move |res| match res {
            Ok(loc) => {
                let place = loc.city.unwrap_or_else(|| tr("My location"));
                c.set_location(loc.lat, loc.lon, place);
                if loc.ip && explicit {
                    c.toast(&tr("Location estimated from your IP address"));
                }
            }
            Err(e) => {
                let name = c.settings.string("city-name");
                let msg = if e.to_lowercase().contains("disabled") {
                    tr("Location services are disabled. Enable them in the system settings or choose a city.")
                } else {
                    tr("Location unavailable. Choose a city in the settings.")
                };
                if !explicit && !name.is_empty() {
                    c.set_location(c.settings.double("city-lat"), c.settings.double("city-lon"), name);
                    c.toast(&msg);
                } else {
                    if !name.is_empty() { c.city_label.set_text(&name); }
                    c.toast(&msg);
                    if name.is_empty() {
                        let cc = c.clone();
                        c.current.section.error(&msg, move || cc.open_settings());
                        c.open_settings();
                    }
                }
            }
        });
    }

    fn set_place(&self, place: &str) {
        self.current.set_place(place);
        self.city_label.set_text(place);
    }

    fn set_location(&self, lat: f64, lon: f64, place: String) {
        {
            let mut s = self.state.borrow_mut();
            s.lat = lat; s.lon = lon; s.place = place.clone(); s.have_location = true;
        }
        self.set_place(&place);
        self.map.set_location(lat, lon);
        self.refresh_all();
    }

    fn refresh_all(&self) {
        self.fetch_current();
        self.fetch_weather();
        self.fetch_alerts();
        self.fetch_radar();
    }

    fn check_ttl(&self) {
        if !self.state.borrow().have_location { return; }
        let stale = |t: Option<Instant>, secs: u64| {
            t.map(|i| i.elapsed().as_secs() > secs).unwrap_or(true)
        };
        let s = self.state.borrow();
        let (c, w, a, r) = (stale(s.t_current, 600), stale(s.t_weather, 1800), stale(s.t_alerts, 600), stale(s.t_radar, 300));
        drop(s);
        if c { self.fetch_current(); }
        if w { self.fetch_weather(); }
        if a { self.fetch_alerts(); }
        if r { self.fetch_radar(); }
    }

    fn render_all(&self) {
        let s = self.state.borrow();
        let units = s.units;
        let de = units.comma;
        if let Some(c) = &s.current { self.current.update(c, &units); }
        if let Some(w) = &s.weather {
            self.hourly.update(&w.weather, &units);
            self.daily.update(&w.weather, &units);
        }
        if let Some(a) = &s.alerts { self.alerts.update(a, de); }
        self.set_place(&s.place);
    }

    fn fetch_current(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        self.current.section.loading();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::current_weather(lat, lon, &tz)).await;
            match res {
                Ok(Ok(resp)) => {
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.current = Some(resp.clone());
                        s.t_current = Some(Instant::now());
                        s.units
                    };
                    c.current.update(&resp, &units);
                }
                _ => {
                    let cc = c.clone();
                    c.current.section.error(&tr("Could not load current weather"), move || cc.fetch_current());
                }
            }
        });
    }

    fn fetch_weather(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        self.hourly.section.loading();
        self.daily.section.loading();
        let start = chrono::Local::now().with_minute(0).unwrap().with_second(0).unwrap().with_nanosecond(0).unwrap();
        let date = start.to_rfc3339();
        let last = (start + chrono::Duration::days(10)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::weather(lat, lon, &date, &last, &tz)).await;
            match res {
                Ok(Ok(resp)) => {
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.weather = Some(resp.clone());
                        s.t_weather = Some(Instant::now());
                        s.units
                    };
                    c.hourly.update(&resp.weather, &units);
                    c.daily.update(&resp.weather, &units);
                }
                _ => {
                    let cc1 = c.clone();
                    let cc2 = c.clone();
                    c.hourly.section.error(&tr("Could not load the forecast"), move || cc1.fetch_weather());
                    c.daily.section.error(&tr("Could not load the forecast"), move || cc2.fetch_weather());
                }
            }
        });
    }

    fn fetch_alerts(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        self.alerts.section.loading();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::alerts(lat, lon, &tz)).await;
            match res {
                Ok(Ok(resp)) => {
                    let (units, place) = {
                        let mut s = c.state.borrow_mut();
                        if let Some(p) = resp.location.as_ref().and_then(|l| l.name.clone()) { s.place = p; }
                        s.alerts = Some(resp.clone());
                        s.t_alerts = Some(Instant::now());
                        (s.units, s.place.clone())
                    };
                    c.set_place(&place);
                    c.alerts.update(&resp, units.comma);
                }
                _ => {
                    let cc = c.clone();
                    c.alerts.section.error(&tr("Could not load warnings"), move || cc.fetch_alerts());
                }
            }
        });
    }

    fn fetch_radar(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        let now = chrono::Local::now();
        let date = (now - chrono::Duration::hours(2)).to_rfc3339();
        let last = (now + chrono::Duration::hours(2)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::radar(lat, lon, 300_000, &date, &last, &tz)?;
                radar::decode_all(&resp)
            }).await;
            {
                let mut s = c.state.borrow_mut();
                s.t_radar = Some(Instant::now());
            }
            match res {
                Ok(Ok(frames)) => c.map.update(frames),
                _ => c.map.update(Vec::new()),
            }
        });
    }
}
