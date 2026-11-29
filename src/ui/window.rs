//! Main window: one scrollable page with all five sections, plus the logic
//! that resolves the location, fetches data and keeps it fresh.

use super::alerts::AlertsSection;
use super::current::CurrentSection;
use super::daily::DailySection;
use super::hourly::HourlySection;
use super::map::MapSection;
use super::settings_window;
use crate::air;
use crate::api;
use crate::i18n::{tr, tr_fmt};
use crate::location;
use crate::pressure;
use crate::radar::{self, Nowcast};
use crate::settings::Settings;
use crate::storms;
use crate::sun;
use crate::units::Units;
use adw::prelude::*;
use chrono::Timelike;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::SystemTime;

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
    air: Option<air::AirResponse>,
    sun: Option<sun::SunResponse>,
    pressure: Option<pressure::Analysis>,
    t_current: Option<SystemTime>,
    t_weather: Option<SystemTime>,
    t_alerts: Option<SystemTime>,
    t_radar: Option<SystemTime>,
    t_radar_ok: Option<SystemTime>,
    t_storms: Option<SystemTime>,
    t_storms_ok: Option<SystemTime>,
    t_air: Option<SystemTime>,
    t_sun: Option<SystemTime>,
    t_pressure: Option<SystemTime>,
    air_error_shown: bool,
    sun_error_shown: bool,
}

/// Monotonic request ids; only the newest request per source may update state.
#[derive(Default)]
struct FetchGen {
    current: Cell<u64>,
    weather: Cell<u64>,
    alerts: Cell<u64>,
    radar: Cell<u64>,
    storms: Cell<u64>,
    air: Cell<u64>,
    sun: Cell<u64>,
    pressure: Cell<u64>,
}

impl FetchGen {
    fn invalidate(&self) {
        for g in [
            &self.current, &self.weather, &self.alerts, &self.radar,
            &self.storms, &self.air, &self.sun, &self.pressure,
        ] {
            g.set(g.get() + 1);
        }
    }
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
    rain_btn: gtk::Button,
    rain_label: gtk::Label,
    toast: adw::ToastOverlay,
    debounce: Rc<Cell<u64>>,
    loc_gen: Rc<Cell<u64>>,
    fetch_gen: Rc<FetchGen>,
}

pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    super::install_tints();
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
    // Closing hides the window only when notifications and background permission
    // are both active; the Quit action still ends the app.
    win.set_hide_on_close(settings.notifications_enabled() && settings.boolean("background-granted"));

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
    // Umbrella in the title bar: open when rain is due within two hours.
    let rain_label = gtk::Label::new(None);
    let rain_btn = gtk::Button::new();
    rain_btn.add_css_class("flat");
    rain_btn.set_child(Some(&rain_label));
    rain_btn.set_tooltip_text(Some(&tr("About Regenschirm")));
    rain_btn.set_visible(false);
    {
        let win = win.clone();
        rain_btn.connect_clicked(move |_| super::about::build(&win).present());
    }
    let settings_btn = gtk::Button::from_icon_name("emblem-system-symbolic");
    settings_btn.set_tooltip_text(Some(&tr("Settings")));
    header.pack_start(&city_btn);
    header.pack_start(&rain_btn);
    header.pack_start(&refresh_btn);
    header.pack_end(&settings_btn);

    let current = CurrentSection::new(&win);
    let hourly = HourlySection::new(units);
    let daily = DailySection::new();
    let alerts = AlertsSection::new();
    let map = MapSection::new(&settings.string("tile-url"), units.comma);
    map.set_autoplay(settings.boolean("autoplay"));

    let left = gtk::Box::new(gtk::Orientation::Vertical, 24);
    left.set_hexpand(true);
    left.set_valign(gtk::Align::Start);
    left.append(&hourly.section.root);
    left.append(&daily.section.root);

    let right = gtk::Box::new(gtk::Orientation::Vertical, 24);
    right.set_hexpand(true);
    right.set_valign(gtk::Align::Start);
    right.append(&map.section.root);
    right.append(&alerts.section.root);

    let columns = gtk::Box::new(gtk::Orientation::Vertical, 24);
    columns.append(&left);
    columns.append(&right);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.append(&current.section.root);
    content.append(&columns);
    // Metric tiles live at the very bottom.
    content.append(&current.tiles);
    // One consolidated source list at the very bottom. The sun-times link used
    // to sit under the dashboard and duplicated sunrise-sunset.org.
    let source = |label: &str, url: &str| format!("<a href=\"{url}\">{label}</a>");
    let links = [
        source(&tr("DWD via Bright Sky"), "https://brightsky.dev"),
        source("DWD GeoServer", "https://maps.dwd.de"),
        source("Open-Meteo (CAMS)", "https://open-meteo.com"),
        source("sunrise-sunset.org", "https://sunrise-sunset.org"),
        source("OpenStreetMap", "https://www.openstreetmap.org/copyright"),
        source("Nominatim", "https://nominatim.org"),
        source("ipwho.is", "https://ipwho.is"),
    ].join(" · ");
    let footer = gtk::Label::new(None);
    footer.set_markup(&tr_fmt("Sources: {links}", &[("links", &links)]));
    footer.add_css_class("caption");
    footer.add_css_class("dim-label");
    footer.set_wrap(true);
    footer.set_xalign(0.0);
    footer.connect_activate_link(|_, uri| {
        let _ = gio::AppInfo::launch_default_for_uri(uri, None::<&gio::AppLaunchContext>);
        glib::Propagation::Stop
    });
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

    let wide = adw::Breakpoint::new(adw::BreakpointCondition::parse("min-width: 1100sp").unwrap());
    wide.add_setter(&columns, "orientation", Some(&gtk::Orientation::Horizontal.to_value()));
    wide.add_setter(&columns, "homogeneous", Some(&glib::Value::from(true)));
    wide.add_setter(&columns, "spacing", Some(&glib::Value::from(32)));
    wide.add_setter(&clamp, "maximum-size", Some(&glib::Value::from(1440)));
    wide.add_setter(&clamp, "tightening-threshold", Some(&glib::Value::from(1200)));
    wide.add_setter(&current.tiles, "max-children-per-line", Some(&glib::Value::from(6u32)));
    win.add_breakpoint(wide);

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
            air: None, sun: None, pressure: None,
            t_current: None, t_weather: None, t_alerts: None, t_radar: None,
            t_radar_ok: None, t_storms: None, t_storms_ok: None,
            t_air: None, t_sun: None, t_pressure: None,
            air_error_shown: false, sun_error_shown: false,
        })),
        settings: settings.clone(),
        current, hourly, daily, alerts, map,
        win: win.clone(),
        city_label: city_label.clone(),
        rain_btn: rain_btn.clone(),
        rain_label: rain_label.clone(),
        toast: toast.clone(),
        debounce: Rc::new(Cell::new(0)),
        loc_gen: Rc::new(Cell::new(0)),
        fetch_gen: Rc::new(FetchGen::default()),
    };

    {
        // The moon gradient is theme-dependent; rebuild the current tiles when
        // the effective color scheme changes.
        let c = ctx.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| c.render_current());
    }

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
                c.sync_widget_config();
            } else if key == "color-scheme" {
                apply_color_scheme(&c.settings);
            } else if key == "autoplay" {
                c.map.set_autoplay(c.settings.boolean("autoplay"));
            } else if matches!(key, "notify-warnings" | "notify-rain" | "background-granted") {
                c.win.set_hide_on_close(
                    c.settings.notifications_enabled() && c.settings.boolean("background-granted"),
                );
            } else if key == "language" || key == "location-mode" || key.starts_with("city-") {
                c.sync_widget_config();
            }
        });
    }

    glib::timeout_add_seconds_local(60, {
        let c = ctx.clone();
        move || { c.check_ttl(); glib::ControlFlow::Continue }
    });

    {
        let c = ctx.clone();
        win.connect_is_active_notify(move |win| {
            if win.is_active() { c.check_ttl(); }
        });
    }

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
        // comma marks a German UI, including via the system language.
        let lang = if Units::from_settings(settings).comma { "de" } else { "en" };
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
        if self.win.application().is_some_and(|a| {
            a.windows().iter().any(|w| w != self.win.upcast_ref::<gtk::Window>() && w.is_visible())
        }) {
            return;
        }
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
        // Every resolution invalidates older lookups still in flight.
        let generation = self.loc_gen.get() + 1;
        self.loc_gen.set(generation);
        let mode = self.settings.string("location-mode");
        let name = self.settings.string("city-name");
        let lat = self.settings.double("city-lat");
        let lon = self.settings.double("city-lon");
        if mode == "city" {
            if !name.is_empty() || lat != 0.0 || lon != 0.0 {
                let place = if name.is_empty() { tr("My location") } else { name };
                self.set_location(lat, lon, place);
            } else {
                // Automatic is off but no city was chosen: never fall back to
                // the device location behind the user's back.
                self.clear_location();
                let msg = tr("Location unavailable. Choose a city in the settings.");
                self.toast(&msg);
                self.location_failed(&msg);
                self.open_settings();
            }
            return;
        }
        let c = self.clone();
        location::locate_async(move |res| {
            // A newer lookup or a manual city choice has superseded this one.
            if c.loc_gen.get() != generation { return; }
            match res {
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
                            c.location_failed(&msg);
                            c.open_settings();
                        }
                    }
                }
            }
        });
    }

    fn set_place(&self, place: &str) {
        self.current.set_place(place);
        self.city_label.set_text(place);
    }

    /// Open umbrella when rain is due within the radar window (two hours ahead),
    /// closed when dry, hidden when there is no radar data.
    fn set_rain(&self, nc: Option<&Nowcast>) {
        let Some(nc) = nc else {
            self.rain_btn.set_visible(false);
            return;
        };
        let rain = matches!(nc, Nowcast::Raining { .. } | Nowcast::Starting { .. });
        self.rain_label.set_text(if rain { "☂️" } else { "🌂" });
        self.rain_btn.set_visible(true);
    }

    /// Show the location error in every section instead of leaving spinners
    /// running forever; each retry re-resolves the location.
    fn location_failed(&self, msg: &str) {
        let retry = |c: Ctx| move || c.resolve_location();
        for section in [
            &self.current.section, &self.hourly.section, &self.daily.section,
            &self.alerts.section, &self.map.section,
        ] {
            section.error(msg, retry(self.clone()));
        }
    }

    /// Drop everything that belongs to the current location.
    fn clear_location(&self) {
        self.fetch_gen.invalidate();
        {
            let mut s = self.state.borrow_mut();
            s.have_location = false;
            s.place = tr("My location");
            s.current = None; s.weather = None; s.alerts = None;
            s.air = None; s.sun = None; s.pressure = None;
            s.t_current = None; s.t_weather = None; s.t_alerts = None; s.t_radar = None;
            s.t_radar_ok = None; s.t_storms = None; s.t_storms_ok = None;
            s.t_air = None; s.t_sun = None; s.t_pressure = None;
            s.air_error_shown = false; s.sun_error_shown = false;
        }
        self.set_place(&tr("My location"));
        self.set_rain(None);
        self.current.clear_tiles();
        self.map.update(Vec::new());
        self.map.update_storms(storms::StormData::default());
    }

    fn set_location(&self, lat: f64, lon: f64, place: String) {
        // Invalidate any location lookup still in flight.
        self.loc_gen.set(self.loc_gen.get() + 1);
        self.clear_location();
        {
            let mut s = self.state.borrow_mut();
            s.lat = lat; s.lon = lon; s.place = place.clone(); s.have_location = true;
        }
        self.set_place(&place);
        self.sync_widget_config();
        self.map.set_location(lat, lon);
        self.refresh_all();
    }

    fn sync_widget_config(&self) {
        let s = self.state.borrow();
        let last = s.have_location.then_some((s.lat, s.lon, s.place.as_str()));
        crate::widget::write_config(&self.settings, last);
    }

    fn refresh_all(&self) {
        self.fetch_current();
        self.fetch_weather();
        self.fetch_alerts();
        self.fetch_radar();
        self.fetch_storms();
        self.fetch_air();
        self.fetch_sun();
        self.fetch_pressure();
    }

    fn check_ttl(&self) {
        // While the window is hidden, background.rs handles warnings and rain;
        // don't pull the full dashboard (and 300 km radar) every few minutes.
        if !self.win.is_visible() || !self.state.borrow().have_location { return; }
        // SystemTime counts suspend time; Instant (CLOCK_MONOTONIC) does not,
        // so a laptop waking from sleep would keep stale data.
        let stale = |t: Option<SystemTime>, secs: u64| {
            t.and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|age| age.as_secs() > secs)
                .unwrap_or(true)
        };
        let s = self.state.borrow();
        let (c, w, a, r, st) = (
            stale(s.t_current, 600),
            stale(s.t_weather, 1800),
            stale(s.t_alerts, 600),
            stale(s.t_radar, 300),
            stale(s.t_storms, 300),
        );
        // Sun times go stale at local midnight, not after a fixed interval.
        // Compare the fetch time, not the API date: that date is in the
        // selected city's time zone and would flip-flop for distant cities.
        let today = chrono::Local::now().date_naive();
        let sun_old = s.t_sun
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).date_naive() != today)
            .unwrap_or(false);
        let (air, sun, pressure) = (
            stale(s.t_air, 3600),
            stale(s.t_sun, 21600) || sun_old,
            stale(s.t_pressure, 3600),
        );
        drop(s);
        if c { self.fetch_current(); }
        if w { self.fetch_weather(); }
        if a { self.fetch_alerts(); }
        if r { self.fetch_radar(); }
        if st { self.fetch_storms(); }
        if air { self.fetch_air(); }
        if sun { self.fetch_sun(); }
        if pressure { self.fetch_pressure(); }
    }

    fn render_all(&self) {
        let s = self.state.borrow();
        let units = s.units;
        let de = units.comma;
        if let Some(c) = &s.current {
            self.current.update(c, s.air.as_ref(), s.sun.as_ref(), s.pressure.as_ref(), &units);
        }
        if let Some(w) = &s.weather {
            self.hourly.update(&w.weather, &units);
            self.daily.update(&w.weather, &units);
        }
        if let Some(a) = &s.alerts { self.alerts.update(a, de); }
        self.set_place(&s.place);
    }

    /// Rebuild the dashboard after current weather, air or sun data changes.
    fn render_current(&self) {
        let s = self.state.borrow();
        if let Some(c) = &s.current {
            self.current.update(c, s.air.as_ref(), s.sun.as_ref(), s.pressure.as_ref(), &s.units);
        }
    }

    fn fetch_current(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.current.get() + 1;
        self.fetch_gen.current.set(generation);
        // Mark the attempt now so a focus change cannot start a second request.
        self.state.borrow_mut().t_current = Some(SystemTime::now());
        self.current.section.loading();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::current_weather(lat, lon, &tz)).await;
            if c.fetch_gen.current.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.current = Some(resp);
                        s.t_current = Some(SystemTime::now());
                    }
                    c.render_current();
                }
                _ => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.current = None;
                        s.t_current = Some(SystemTime::now());
                    }
                    // The tiles sit outside the section, so their old values
                    // would survive the error state.
                    c.current.clear_tiles();
                    let cc = c.clone();
                    c.current.section.error(&tr("Could not load current weather"), move || cc.fetch_current());
                }
            }
        });
    }

    fn fetch_weather(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.weather.get() + 1;
        self.fetch_gen.weather.set(generation);
        self.state.borrow_mut().t_weather = Some(SystemTime::now());
        self.hourly.section.loading();
        self.daily.section.loading();
        // Truncate via subtraction: local-time setters can be ambiguous during
        // the repeated hour when DST ends.
        let now = chrono::Local::now();
        let start = now
            - chrono::Duration::minutes(now.minute() as i64)
            - chrono::Duration::seconds(now.second() as i64)
            - chrono::Duration::nanoseconds(now.nanosecond() as i64);
        let date = start.to_rfc3339();
        let last = (start + chrono::Duration::days(10)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::weather(lat, lon, &date, &last, &tz)).await;
            if c.fetch_gen.weather.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.weather = Some(resp.clone());
                        s.t_weather = Some(SystemTime::now());
                        s.units
                    };
                    c.hourly.update(&resp.weather, &units);
                    c.daily.update(&resp.weather, &units);
                }
                _ => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.weather = None;
                        s.t_weather = Some(SystemTime::now());
                    }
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
        let generation = self.fetch_gen.alerts.get() + 1;
        self.fetch_gen.alerts.set(generation);
        self.state.borrow_mut().t_alerts = Some(SystemTime::now());
        self.alerts.section.loading();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || api::alerts(lat, lon, &tz)).await;
            if c.fetch_gen.alerts.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    let (units, place) = {
                        let mut s = c.state.borrow_mut();
                        if let Some(p) = resp.location.as_ref().and_then(|l| l.name.clone()) { s.place = p; }
                        s.alerts = Some(resp.clone());
                        s.t_alerts = Some(SystemTime::now());
                        (s.units, s.place.clone())
                    };
                    c.set_place(&place);
                    c.sync_widget_config();
                    c.alerts.update(&resp, units.comma);
                }
                _ => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.alerts = None;
                        s.t_alerts = Some(SystemTime::now());
                    }
                    let cc = c.clone();
                    c.alerts.section.error(&tr("Could not load warnings"), move || cc.fetch_alerts());
                }
            }
        });
    }

    fn fetch_air(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.air.get() + 1;
        self.fetch_gen.air.set(generation);
        self.state.borrow_mut().t_air = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || air::fetch(lat, lon)).await;
            if c.fetch_gen.air.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.air = Some(resp);
                        s.t_air = Some(SystemTime::now());
                        s.air_error_shown = false;
                    }
                    c.render_current();
                }
                _ => {
                    let first = {
                        let mut s = c.state.borrow_mut();
                        s.air = None;
                        s.t_air = Some(SystemTime::now());
                        let first = !s.air_error_shown;
                        s.air_error_shown = true;
                        first
                    };
                    if first { c.toast(&tr("Could not load air quality")); }
                    c.render_current();
                }
            }
        });
    }

    fn fetch_sun(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.sun.get() + 1;
        self.fetch_gen.sun.set(generation);
        self.state.borrow_mut().t_sun = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || sun::fetch(lat, lon)).await;
            if c.fetch_gen.sun.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.sun = Some(resp);
                        s.t_sun = Some(SystemTime::now());
                        s.sun_error_shown = false;
                    }
                    c.render_current();
                }
                _ => {
                    let first = {
                        let mut s = c.state.borrow_mut();
                        s.sun = None;
                        s.t_sun = Some(SystemTime::now());
                        let first = !s.sun_error_shown;
                        s.sun_error_shown = true;
                        first
                    };
                    if first { c.toast(&tr("Could not load the sun and moon data")); }
                    c.render_current();
                }
            }
        });
    }

    fn fetch_pressure(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        if !self.state.borrow().have_location { return; }
        // Model fields update slowly; a manual dashboard refresh must not
        // trigger another 49-point grid request within the same hour unless the
        // previous attempt failed.
        let fresh = {
            let s = self.state.borrow();
            s.pressure.is_some()
                && s.t_pressure
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .map(|age| age.as_secs() < 3600)
                    .unwrap_or(false)
        };
        if fresh { return; }
        self.state.borrow_mut().t_pressure = Some(SystemTime::now());
        let generation = self.fetch_gen.pressure.get() + 1;
        self.fetch_gen.pressure.set(generation);
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || pressure::fetch(lat, lon)).await;
            if c.fetch_gen.pressure.get() != generation { return; }
            match res {
                Ok(Ok(analysis)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.pressure = Some(analysis);
                        s.t_pressure = Some(SystemTime::now());
                    }
                }
                _ => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.pressure = None;
                        s.t_pressure = Some(SystemTime::now());
                    }
                }
            }
            c.render_current();
        });
    }

    fn fetch_radar(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.radar.get() + 1;
        self.fetch_gen.radar.set(generation);
        // Show the spinner until a first set of frames has ever loaded, and
        // mark the attempt so a focus change cannot start a second request.
        let first = {
            let mut s = self.state.borrow_mut();
            let first = s.t_radar_ok.is_none();
            s.t_radar = Some(SystemTime::now());
            first
        };
        if first { self.map.section.loading(); }
        let now = chrono::Local::now();
        let date = (now - chrono::Duration::hours(2)).to_rfc3339();
        let last = (now + chrono::Duration::hours(2)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::radar(lat, lon, 300_000, &date, &last, &tz)?;
                radar::decode_all(&resp)
            }).await;
            if c.fetch_gen.radar.get() != generation { return; }
            match res {
                Ok(Ok(frames)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_radar = Some(SystemTime::now());
                        s.t_radar_ok = s.t_radar;
                    }
                    let nc = radar::nowcast(&frames, lat, lon, chrono::Utc::now());
                    c.set_rain(nc.as_ref());
                    c.map.update(frames);
                }
                // Keep the last good frames and retry on the normal TTL instead
                // of re-requesting the big radar grid every minute.
                _ => {
                    let (stale, first) = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_radar_ok.and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 20 * 60)
                            .unwrap_or(true);
                        let first = s.t_radar_ok.is_none();
                        s.t_radar = Some(SystemTime::now());
                        (stale, first)
                    };
                    // A nowcast hours old is worse than none.
                    if stale { c.set_rain(None); }
                    if first {
                        let cc = c.clone();
                        c.map.section.error(&tr("Could not load the radar"), move || cc.fetch_radar());
                    }
                }
            }
        });
    }

    fn fetch_storms(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        if !self.state.borrow().have_location { return; }
        let generation = self.fetch_gen.storms.get() + 1;
        self.fetch_gen.storms.set(generation);
        self.state.borrow_mut().t_storms = Some(SystemTime::now());
        let now = chrono::Utc::now();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || storms::fetch(lat, lon, now)).await;
            if c.fetch_gen.storms.get() != generation { return; }
            match res {
                Ok(Ok(data)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_storms = Some(SystemTime::now());
                        s.t_storms_ok = s.t_storms;
                    }
                    c.map.update_storms(data);
                }
                _ => {
                    let stale = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_storms_ok
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 20 * 60)
                            .unwrap_or(true);
                        s.t_storms = Some(SystemTime::now());
                        stale
                    };
                    if stale {
                        c.map.update_storms(storms::StormData::default());
                    }
                }
            }
        });
    }
}
