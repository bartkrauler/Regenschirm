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
use crate::biowetter;
use crate::fire_danger;
use crate::i18n::{tr, tr_fmt};
use crate::location;
use crate::pollen::{self, PollenKind};
use crate::pressure;
use crate::radar::{self, Nowcast};
use crate::report;
use crate::settings::Settings;
use crate::storms;
use crate::sun;
use crate::units::Units;
use crate::uv;
use crate::warning_map;
use adw::prelude::*;
use chrono::Timelike;
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

struct State {
    lat: f64,
    lon: f64,
    place: String,
    have_location: bool,
    /// The place came from the device, not from a city the user picked.
    automatic: bool,
    units: Units,
    tz: String,
    current: Option<api::CurrentResponse>,
    weather: Option<api::WeatherResponse>,
    alerts: Option<api::AlertsResponse>,
    air: Option<air::AirResponse>,
    uv: Option<uv::DwdUvReport>,
    sun: Option<sun::SunResponse>,
    pressure: Option<pressure::Analysis>,
    pollen: Option<pollen::PollenReport>,
    biowetter: Option<biowetter::BiowetterReport>,
    fire_danger: Option<fire_danger::FireDangerReport>,
    report: Option<report::DwdReport>,
    report_state: Option<String>,
    rain_nowcast: Option<Nowcast>,
    storm_nowcast: Option<storms::StormNowcast>,
    t_current: Option<SystemTime>,
    t_weather: Option<SystemTime>,
    t_alerts: Option<SystemTime>,
    t_radar: Option<SystemTime>,
    t_radar_ok: Option<SystemTime>,
    t_storms: Option<SystemTime>,
    t_storms_ok: Option<SystemTime>,
    t_warning_map: Option<SystemTime>,
    t_warning_map_ok: Option<SystemTime>,
    t_air: Option<SystemTime>,
    t_uv: Option<SystemTime>,
    t_sun: Option<SystemTime>,
    t_pressure: Option<SystemTime>,
    t_pollen: Option<SystemTime>,
    t_biowetter: Option<SystemTime>,
    t_fire_danger: Option<SystemTime>,
    t_report: Option<SystemTime>,
    air_error_shown: bool,
    sun_error_shown: bool,
    offline_toast_shown: bool,
}

/// Monotonic request ids; only the newest request per source may update state.
/// `*_flying` holds the generation currently in flight, so a repeated manual
/// refresh does not start a second download whose result would be discarded.
#[derive(Default)]
struct FetchGen {
    current: Cell<u64>,
    weather: Cell<u64>,
    alerts: Cell<u64>,
    radar: Cell<u64>,
    storms: Cell<u64>,
    warning_map: Cell<u64>,
    air: Cell<u64>,
    uv: Cell<u64>,
    sun: Cell<u64>,
    pressure: Cell<u64>,
    pollen: Cell<u64>,
    biowetter: Cell<u64>,
    fire_danger: Cell<u64>,
    report: Cell<u64>,
    current_flying: Cell<Option<u64>>,
    weather_flying: Cell<Option<u64>>,
    alerts_flying: Cell<Option<u64>>,
    radar_flying: Cell<Option<u64>>,
    storms_flying: Cell<Option<u64>>,
    warning_map_flying: Cell<Option<u64>>,
    air_flying: Cell<Option<u64>>,
    uv_flying: Cell<Option<u64>>,
    sun_flying: Cell<Option<u64>>,
    pressure_flying: Cell<Option<u64>>,
    pollen_flying: Cell<Option<u64>>,
    biowetter_flying: Cell<Option<u64>>,
    fire_danger_flying: Cell<Option<u64>>,
    report_flying: Cell<Option<u64>>,
}

impl FetchGen {
    fn invalidate(&self) {
        for g in [
            &self.current, &self.weather, &self.alerts, &self.radar,
            &self.storms, &self.warning_map, &self.air, &self.uv, &self.sun,
            &self.pressure, &self.pollen, &self.biowetter, &self.fire_danger,
            &self.report,
        ] {
            g.set(g.get() + 1);
        }
        for f in [
            &self.current_flying, &self.weather_flying, &self.alerts_flying,
            &self.radar_flying, &self.storms_flying, &self.warning_map_flying,
            &self.air_flying, &self.uv_flying, &self.sun_flying,
            &self.pressure_flying, &self.pollen_flying, &self.biowetter_flying,
            &self.fire_danger_flying, &self.report_flying,
        ] {
            f.set(None);
        }
    }

    /// Start a fetch unless the current generation is already in flight.
    /// A superseded in-flight request (generation moved on) does not block.
    fn begin(&self, counter: &Cell<u64>, flying: &Cell<Option<u64>>) -> Option<u64> {
        if flying.get() == Some(counter.get()) && counter.get() != 0 {
            return None;
        }
        let next = counter.get() + 1;
        counter.set(next);
        flying.set(Some(next));
        Some(next)
    }

    fn finish(&self, flying: &Cell<Option<u64>>, generation: u64) {
        if flying.get() == Some(generation) {
            flying.set(None);
        }
    }

    /// Always start a new generation, superseding any in-flight request.
    /// Used when a dependent source must refetch even if its previous
    /// request (for the old region) is still running.
    fn begin_supersede(&self, counter: &Cell<u64>, flying: &Cell<Option<u64>>) -> Option<u64> {
        let next = counter.get() + 1;
        counter.set(next);
        flying.set(Some(next));
        Some(next)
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
    win: glib::WeakRef<adw::ApplicationWindow>,
    city_label: gtk::Label,
    rain_btn: gtk::Button,
    history_btn: gtk::Button,
    toast: adw::ToastOverlay,
    scrolled: gtk::ScrolledWindow,
    debounce: Rc<Cell<u64>>,
    loc_gen: Rc<Cell<u64>>,
    fetch_gen: Rc<FetchGen>,
    render_pending: Rc<Cell<bool>>,
    settings_dialog: Rc<RefCell<Option<adw::PreferencesDialog>>>,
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
    let rain_icon = gtk::Image::from_icon_name("umbrella-symbolic");
    rain_icon.set_pixel_size(16);
    let rain_btn = gtk::Button::new();
    rain_btn.add_css_class("flat");
    rain_btn.set_child(Some(&rain_icon));
    rain_btn.set_tooltip_text(Some(&tr("Show the rain radar")));
    rain_btn.set_visible(false);
    let settings_btn = gtk::Button::from_icon_name("emblem-system-symbolic");
    settings_btn.set_tooltip_text(Some(&tr("Settings")));
    let history_btn = gtk::Button::from_icon_name("x-office-calendar-symbolic");
    history_btn.set_tooltip_text(Some(&tr("Past weather")));
    history_btn.set_sensitive(false);
    header.pack_start(&city_btn);
    header.pack_start(&rain_btn);
    header.pack_start(&refresh_btn);
    header.pack_end(&settings_btn);
    header.pack_end(&history_btn);

    let current = CurrentSection::new(&win);
    let hourly = HourlySection::new(units);
    let daily = DailySection::new();
    let alerts = AlertsSection::new();
    let map = MapSection::new(&settings, units);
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
    let tiles_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let tiles_title = gtk::Label::new(Some(&tr("Details")));
    tiles_title.add_css_class("title-3");
    tiles_title.set_xalign(0.0);
    tiles_title.set_hexpand(true);
    let customize_btn = gtk::Button::with_label(&tr("Customize"));
    customize_btn.add_css_class("flat");
    customize_btn.set_valign(gtk::Align::Center);
    tiles_head.append(&tiles_title);
    tiles_head.append(&customize_btn);
    content.append(&tiles_head);
    content.append(&current.tiles);
    // One consolidated source list at the very bottom. The sun-times link used
    // to sit under the dashboard and duplicated sunrise-sunset.org.
    let source = |label: &str, url: &str| format!("<a href=\"{url}\">{label}</a>");
    let links = [
        source(&tr("DWD via Bright Sky"), "https://brightsky.dev"),
        source("DWD Open Data", "https://opendata.dwd.de"),
        source("DWD GeoServer", "https://maps.dwd.de"),
        source("Open-Meteo (CAMS)", "https://open-meteo.com"),
        source("DWD Pollenflug", "https://www.dwd.de/DE/leistungen/pollenflug/pollenflug.html"),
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
    toolbar.set_top_bar_style(adw::ToolbarStyle::Flat);
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toast));
    win.set_content(Some(&toolbar));

    let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 500sp").unwrap());
    bp.add_setter(map.map_widget(), "height-request", Some(&glib::Value::from(300)));
    bp.add_setter(&header, "show-title", Some(&glib::Value::from(false)));
    bp.add_setter(&city_label, "max-width-chars", Some(&glib::Value::from(12)));
    bp.add_setter(&current.hero_columns, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
    win.add_breakpoint(bp);

    let wide = adw::Breakpoint::new(adw::BreakpointCondition::parse("min-width: 1100sp").unwrap());
    wide.add_setter(&columns, "orientation", Some(&gtk::Orientation::Horizontal.to_value()));
    wide.add_setter(&columns, "homogeneous", Some(&glib::Value::from(true)));
    wide.add_setter(&columns, "spacing", Some(&glib::Value::from(32)));
    wide.add_setter(&clamp, "maximum-size", Some(&glib::Value::from(1440)));
    wide.add_setter(&clamp, "tightening-threshold", Some(&glib::Value::from(1200)));
    wide.add_setter(&current.tiles, "max-children-per-line", Some(&glib::Value::from(4u32)));
    win.add_breakpoint(wide);

    apply_color_scheme(&settings);
    let style_map_id = {
        let map = map.clone();
        let mgr = adw::StyleManager::default();
        map.set_dark(mgr.is_dark());
        mgr.connect_dark_notify(move |mgr| map.set_dark(mgr.is_dark()))
    };

    let ctx = Ctx {
        state: Rc::new(RefCell::new(State {
            lat: 0.0, lon: 0.0, place: tr("My location"), have_location: false,
            automatic: false,
            units, tz, current: None, weather: None, alerts: None,
            air: None, uv: None, sun: None, pressure: None, pollen: None,
            biowetter: None, fire_danger: None, report: None, report_state: None,
            rain_nowcast: None, storm_nowcast: None,
            t_current: None, t_weather: None, t_alerts: None, t_radar: None,
            t_radar_ok: None, t_storms: None, t_storms_ok: None,
            t_warning_map: None, t_warning_map_ok: None,
            t_air: None, t_uv: None, t_sun: None, t_pressure: None,
            t_pollen: None, t_biowetter: None, t_fire_danger: None, t_report: None,
            air_error_shown: false, sun_error_shown: false, offline_toast_shown: false,
        })),
        settings: settings.clone(),
        current, hourly, daily, alerts, map,
        win: win.downgrade(),
        city_label: city_label.clone(),
        rain_btn: rain_btn.clone(),
        history_btn: history_btn.clone(),
        toast: toast.clone(),
        scrolled: scrolled.clone(),
        debounce: Rc::new(Cell::new(0)),
        loc_gen: Rc::new(Cell::new(0)),
        fetch_gen: Rc::new(FetchGen::default()),
        render_pending: Rc::new(Cell::new(false)),
        settings_dialog: Rc::new(RefCell::new(None)),
    };

    {
        let c = ctx.clone();
        rain_btn.connect_clicked(move |_| c.show_radar());
    }
    {
        let c = ctx.clone();
        history_btn.connect_clicked(move |_| c.open_history());
    }
    {
        let c = ctx.clone();
        ctx.current.connect_radar_clicked(move || c.show_radar());
    }
    {
        let c = ctx.clone();
        ctx.current.connect_report_clicked(move || c.show_report());
    }

    {
        let c = ctx.clone();
        customize_btn.connect_clicked(move |_| c.open_settings(true));
    }
    {
        let action = gtk::gio::SimpleAction::new("location", None);
        let button = city_btn.clone();
        action.connect_activate(move |_, _| button.popup());
        win.add_action(&action);
    }
    {
        let c = ctx.clone();
        let action = gtk::gio::SimpleAction::new("settings", None);
        action.connect_activate(move |_, _| c.open_settings(false));
        win.add_action(&action);
    }
    {
        let c = ctx.clone();
        let action = gtk::gio::SimpleAction::new("refresh", None);
        action.connect_activate(move |_, _| c.refresh_all());
        win.add_action(&action);
    }
    {
        // Bare Space toggles the radar loop; never steal modifiers or keys that
        // belong to a focused control, popover or dialog.
        let c = ctx.clone();
        let key = gtk::EventControllerKey::new();
        key.connect_key_pressed(move |_, keyval, _, modifiers| {
            if keyval != gtk::gdk::Key::space {
                return glib::Propagation::Proceed;
            }
            let blocked = gtk::gdk::ModifierType::CONTROL_MASK
                | gtk::gdk::ModifierType::ALT_MASK
                | gtk::gdk::ModifierType::SUPER_MASK
                | gtk::gdk::ModifierType::META_MASK;
            let Some(win) = c.win.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if modifiers.intersects(blocked) || win.visible_dialog().is_some() {
                return glib::Propagation::Proceed;
            }
            if let Some(focus) = gtk::prelude::GtkWindowExt::focus(&win) {
                let interactive = focus.is::<gtk::Editable>()
                    || focus.is::<gtk::Text>()
                    || focus.is::<gtk::Button>()
                    || focus.is::<gtk::Scale>()
                    || focus.is::<gtk::Expander>();
                if interactive
                    || focus.ancestor(gtk::Popover::static_type()).is_some()
                {
                    return glib::Propagation::Proceed;
                }
            }
            c.map.toggle_play();
            glib::Propagation::Stop
        });
        win.add_controller(key);
    }

    let style_render_id = {
        // The moon gradient is theme-dependent; rebuild the current tiles when
        // the effective color scheme changes.
        let c = ctx.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| c.render_current())
    };

    {
        let c = ctx.clone();
        let on_auto = { let c = c.clone(); move || c.use_my_location() };
        let on_city = { let c = c.clone(); move || c.schedule_resolve() };
        city_btn.set_popover(Some(&location_popover(&settings, c.state.clone(), on_auto, on_city)));
    }

    {
        let c = ctx.clone();
        settings_btn.connect_clicked(move |_| c.open_settings(false));
    }
    {
        let c = ctx.clone();
        refresh_btn.connect_clicked(move |_| c.refresh_all());
    }
    let settings_changed_id = {
        let c = ctx.clone();
        settings.raw().connect_changed(None, move |_, key| {
            if key.starts_with("unit-") {
                let units = Units::from_settings(&c.settings);
                c.state.borrow_mut().units = units;
                c.render_all();
                c.sync_widget_config(None);
            } else if key == "color-scheme" {
                apply_color_scheme(&c.settings);
            } else if key == "weather-background" {
                c.apply_weather_bg();
                c.sync_widget_config(None);
            } else if key == "autoplay" {
                c.map.set_autoplay(c.settings.boolean("autoplay"));
            } else if key == "radar-coverage" {
                // Reload at once with the new area; an in-flight request for
                // the old area is superseded and its result discarded.
                c.fetch_radar(true);
            } else if key == "pollen-filter" {
                c.render_current();
                c.sync_widget_config(None);
            } else if key == "hidden-tiles" || key == "pinned-tiles" {
                c.render_current();
            } else if matches!(
                key,
                "notify-warnings" | "notify-rain" | "notify-storms" | "notify-pollen" | "background-granted"
            ) {
                if let Some(win) = c.win.upgrade() {
                    win.set_hide_on_close(
                        c.settings.notifications_enabled() && c.settings.boolean("background-granted"),
                    );
                }
            } else if key == "language" || key == "location-mode" || key.starts_with("city-") {
                c.sync_widget_config(None);
            }
        })
    };

    let refresh_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    *refresh_timer.borrow_mut() = Some(glib::timeout_add_seconds_local(60, {
        let c = ctx.clone();
        move || { c.check_ttl(); glib::ControlFlow::Continue }
    }));

    let focus_id = {
        let c = ctx.clone();
        win.connect_is_active_notify(move |win| {
            if win.is_active() { c.check_ttl(); }
        })
    };

    ctx.resolve_location();

    // GTK focuses the first control on the first map and scrolls the dashboard
    // down to it; keep the scroll container focused at the top instead.
    {
        let scrolled = scrolled.clone();
        let once = Rc::new(Cell::new(false));
        win.connect_map(move |_| {
            if once.replace(true) {
                return;
            }
            let scrolled = scrolled.clone();
            glib::idle_add_local_once(move || {
                // Focusing the scroll container keeps keyboard scrolling and
                // Space working without selecting a control further down.
                scrolled.grab_focus();
                scrolled.vadjustment().set_value(0.0);
            });
        });
    }

    {
        // A window that is really closed (background mode) must drop its timers,
        // global signal handlers and radar cache instead of leaking a copy per
        // open/close cycle.
        let map = ctx.map.clone();
        let fetch_gen = ctx.fetch_gen.clone();
        let loc_gen = ctx.loc_gen.clone();
        let settings = settings.clone();
        let refresh_timer = refresh_timer.clone();
        let style_manager = adw::StyleManager::default();
        let city_btn = city_btn.clone();
        let focus_id = RefCell::new(Some(focus_id));
        let settings_changed_id = RefCell::new(Some(settings_changed_id));
        let style_map_id = RefCell::new(Some(style_map_id));
        let style_render_id = RefCell::new(Some(style_render_id));
        win.connect_destroy(move |win| {
            if let Some(id) = focus_id.borrow_mut().take() {
                win.disconnect(id);
            }
            if let Some(id) = settings_changed_id.borrow_mut().take() {
                settings.raw().disconnect(id);
            }
            if let Some(id) = style_map_id.borrow_mut().take() {
                style_manager.disconnect(id);
            }
            if let Some(id) = style_render_id.borrow_mut().take() {
                style_manager.disconnect(id);
            }
            if let Some(id) = refresh_timer.borrow_mut().take() {
                id.remove();
            }
            fetch_gen.invalidate();
            loc_gen.set(loc_gen.get() + 1);
            map.dispose();
            city_btn.set_popover(None::<&gtk::Popover>);
        });
    }

    win
}

fn location_popover(
    settings: &Settings,
    state: Rc<RefCell<State>>,
    on_auto: impl Fn() + 'static,
    on_city: impl Fn() + 'static,
) -> gtk::Popover {
    let on_auto = Rc::new(on_auto);
    let on_city: Rc<dyn Fn()> = Rc::new(on_city);
    let popover = gtk::Popover::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_size_request(320, -1);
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

    let saved_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let saved_title = gtk::Label::new(Some(&tr("Saved places")));
    saved_title.set_xalign(0.0);
    saved_title.add_css_class("caption");
    saved_title.add_css_class("dim-label");
    let saved_list = gtk::ListBox::new();
    saved_list.set_selection_mode(gtk::SelectionMode::None);
    saved_list.set_activate_on_single_click(true);
    saved_list.add_css_class("boxed-list");
    saved_box.append(&saved_title);
    saved_box.append(&saved_list);
    saved_box.set_visible(false);
    content.append(&saved_box);

    let auto = gtk::Button::with_label(&tr("Use my location"));
    auto.add_css_class("flat");
    auto.set_halign(gtk::Align::Start);
    content.append(&auto);
    popover.set_child(Some(&content));

    {
        let s = settings.clone();
        // German marks the UI language, including via the system language.
        let lang = if crate::units::is_german(settings) { "de" } else { "en" };
        let results = results.clone();
        let popover = popover.downgrade();
        let on_city = Rc::clone(&on_city);
        entry.connect_activate(move |entry| {
            let query = entry.text().to_string();
            if query.trim().is_empty() { return; }
            let s = s.clone();
            let popover = popover.clone();
            let on_city = on_city.clone();
            super::location_picker::search_into(query, lang, &results, move |p| {
                location::remember_saved(&s, location::SavedLocation {
                    name: p.name.clone(),
                    lat: p.lat,
                    lon: p.lon,
                });
                s.set_string("city-name", &p.name);
                s.set_double("city-lat", p.lat);
                s.set_double("city-lon", p.lon);
                s.set_string("location-mode", "city");
                on_city();
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
        });
    }
    {
        let settings = settings.clone();
        let on_city = on_city.clone();
        let popover_for_row = popover.downgrade();
        saved_list.connect_row_activated(move |_, row| {
            let saved = location::parse_saved(&settings.string("saved-locations"));
            if let Some(place) = saved.get(row.index() as usize) {
                settings.set_string("city-name", &place.name);
                settings.set_double("city-lat", place.lat);
                settings.set_double("city-lon", place.lon);
                settings.set_string("location-mode", "city");
                on_city();
                if let Some(popover) = popover_for_row.upgrade() {
                    popover.popdown();
                }
            }
        });
    }
    {
        let popover = popover.downgrade();
        auto.connect_clicked(move |_| {
            on_auto();
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        });
    }

    let saved_gen = Rc::new(Cell::new(0u64));
    let saved_busy = Rc::new(Cell::new(false));
    let saved_cooldown: Rc<RefCell<HashMap<(i32, i32), SystemTime>>> = Rc::new(RefCell::new(HashMap::new()));
    let refresh_saved: Rc<dyn Fn()> = Rc::new({
        let list = saved_list.clone();
        let container = saved_box.clone();
        let settings = settings.clone();
        let state = state.clone();
        move || {
            let units = state.borrow().units;
            fill_saved(&list, &container, &settings, &units);
        }
    });
    refresh_saved();
    popover.connect_show({
        let refresh_saved = refresh_saved.clone();
        let settings = settings.clone();
        let saved_gen = saved_gen.clone();
        let saved_busy = saved_busy.clone();
        let saved_cooldown = saved_cooldown.clone();
        let state = state.clone();
        move |pop| {
            refresh_saved();
            if saved_busy.get() {
                return;
            }
            let now = SystemTime::now();
            let key_of = |lat: f64, lon: f64| ((lat * 100.0).round() as i32, (lon * 100.0).round() as i32);
            let saved = location::parse_saved(&settings.string("saved-locations"));
            let stale: Vec<(f64, f64)> = {
                let cd = saved_cooldown.borrow();
                saved
                    .into_iter()
                    .filter(|p| {
                        let recently_tried = cd
                            .get(&key_of(p.lat, p.lon))
                            .and_then(|t| now.duration_since(*t).ok())
                            .is_some_and(|age| age.as_secs() < 120);
                        !recently_tried
                            && crate::cache::load::<api::CurrentResponse>("current", p.lat, p.lon, 600).is_none()
                    })
                    .map(|p| (p.lat, p.lon))
                    .collect()
            };
            if stale.is_empty() {
                return;
            }
            {
                let mut cd = saved_cooldown.borrow_mut();
                for &(lat, lon) in &stale {
                    cd.insert(key_of(lat, lon), now);
                }
            }
            saved_busy.set(true);
            let generation = saved_gen.get() + 1;
            saved_gen.set(generation);
            let tz = state.borrow().tz.clone();
            let pop = pop.downgrade();
            let saved_gen = saved_gen.clone();
            let saved_busy = saved_busy.clone();
            let refresh_saved = refresh_saved.clone();
            glib::MainContext::default().spawn_local(async move {
                let updated = gio::spawn_blocking(move || {
                    let mut any = false;
                    // Reuse one keep-alive TLS session sequentially instead of opening 20 sockets at once.
                    for (lat, lon) in stale {
                        if let Ok(cur) = api::current_weather(lat, lon, &tz) {
                            crate::cache::save("current", lat, lon, &cur);
                            any = true;
                        }
                        if let Ok(al) = api::alerts(lat, lon, &tz) {
                            crate::cache::save("alerts", lat, lon, &al);
                            any = true;
                        }
                    }
                    any
                })
                .await
                .unwrap_or(false);
                saved_busy.set(false);
                if updated
                    && saved_gen.get() == generation
                    && pop.upgrade().is_some_and(|pop| pop.is_visible())
                {
                    refresh_saved();
                }
            });
        }
    });
    popover
}

/// Rebuilds the saved-place rows from GSettings + cached mini-weather. Remove
/// buttons re-enter this helper so the list always matches storage.
fn fill_saved(list: &gtk::ListBox, container: &gtk::Box, settings: &Settings, units: &Units) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let saved = location::parse_saved(&settings.string("saved-locations"));
    container.set_visible(!saved.is_empty());

    let now_utc = chrono::Utc::now();
    for place in saved {
        let row = gtk::ListBoxRow::new();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.set_margin_top(6);
        content.set_margin_bottom(6);
        content.set_margin_start(10);
        content.set_margin_end(6);

        let cached_cur = crate::cache::load::<api::CurrentResponse>("current", place.lat, place.lon, 30 * 60);
        let cached_alerts = crate::cache::load::<api::AlertsResponse>("alerts", place.lat, place.lon, 30 * 60);

        let icon = if let Some((ref cur, _)) = cached_cur {
            gtk::Image::from_icon_name(super::weather_icon(cur.weather.icon.as_deref()))
        } else {
            let img = gtk::Image::from_icon_name("mark-location-symbolic");
            img.add_css_class("dim-label");
            img
        };
        icon.set_pixel_size(18);
        icon.set_valign(gtk::Align::Center);
        content.append(&icon);

        let label = gtk::Label::new(Some(&place.name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        content.append(&label);

        if let Some((ref al, _)) = cached_alerts {
            if !super::alerts::visible_alerts(al, now_utc).is_empty() {
                let warn_icon = gtk::Image::from_icon_name("warning-symbolic");
                warn_icon.set_pixel_size(14);
                warn_icon.add_css_class("warning");
                warn_icon.set_valign(gtk::Align::Center);
                content.append(&warn_icon);
            }
        }

        if let Some(temp) = cached_cur.as_ref().and_then(|(c, _)| c.weather.temperature) {
            let t = gtk::Label::new(Some(&units.temperature(temp)));
            t.add_css_class("caption");
            t.add_css_class("dim-label");
            t.set_valign(gtk::Align::Center);
            content.append(&t);
        }

        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.add_css_class("flat");
        remove.add_css_class("circular");
        remove.set_tooltip_text(Some(&tr("Remove")));
        remove.set_valign(gtk::Align::Center);
        content.append(&remove);
        row.set_child(Some(&content));
        list.append(&row);

        let settings = settings.clone();
        let list = list.clone();
        let container = container.clone();
        let units = *units;
        remove.connect_clicked(move |_| {
            let mut saved = location::parse_saved(&settings.string("saved-locations"));
            location::remove_saved(&mut saved, &place);
            settings.set_string("saved-locations", &location::serialize_saved(&saved));
            fill_saved(&list, &container, &settings, &units);
        });
    }
}

fn apply_color_scheme(settings: &Settings) {
    let mgr = adw::StyleManager::default();
    mgr.set_color_scheme(match settings.string("color-scheme").as_str() {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

fn set_weather_bg(win: &adw::ApplicationWindow, enabled: bool, icon: Option<&str>) {
    win.remove_css_class("weather-bg");
    for cls in super::WEATHER_BG_CLASSES {
        win.remove_css_class(cls);
    }
    if enabled {
        if let Some(icon) = icon {
            win.add_css_class("weather-bg");
            win.add_css_class(super::weather_bg_class(Some(icon)));
        }
    }
}

/// Keep a failed fetch just inside its TTL so `check_ttl` retries in about two
/// minutes instead of waiting the full interval.
fn retry_after(ttl_secs: u64) -> Option<SystemTime> {
    SystemTime::now().checked_sub(std::time::Duration::from_secs(ttl_secs.saturating_sub(120)))
}

fn is_fresh(saved: Option<SystemTime>, ttl_secs: u64) -> bool {
    saved
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age.as_secs() < ttl_secs)
}

/// The DWD warning-area name stands in for the place only when the device found
/// the location. A city the user picked keeps its own name instead of turning
/// into the warning area ("Berl. - Mitte").
fn place_from_alerts(automatic: bool, alerts: &api::AlertsResponse) -> Option<String> {
    if !automatic { return None; }
    alerts.location.as_ref().and_then(|l| l.name.clone())
}

/// Midnight at the start of the local day. The forecast starts there so that
/// "Today" in the 10-day list covers the whole day; the hours already past come
/// back as measured values, and the 48-hour chart skips them itself.
fn day_start<Tz: chrono::TimeZone>(now: chrono::DateTime<Tz>) -> chrono::DateTime<Tz> {
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| midnight.and_local_timezone(now.timezone()).earliest())
        // A zone whose midnight does not exist (a DST gap): start at the current
        // hour, truncated via subtraction because local-time setters can be
        // ambiguous during the repeated hour when DST ends.
        .unwrap_or_else(|| {
            now.clone()
                - chrono::Duration::minutes(now.minute() as i64)
                - chrono::Duration::seconds(now.second() as i64)
                - chrono::Duration::nanoseconds(now.nanosecond() as i64)
        })
}

/// Today's forecast minimum and maximum from the loaded hourly records.
fn today_range(weather: Option<&api::WeatherResponse>) -> Option<(f64, f64)> {
    let today = chrono::Local::now().date_naive();
    let day = super::daily::aggregate(&weather?.weather)
        .into_iter()
        .find(|day| day.date == today)?;
    match (day.tmin, day.tmax) {
        (Some(low), Some(high)) => Some((low, high)),
        _ => None,
    }
}

const RADAR_CACHE_TTL_SECS: i64 = 30 * 60;

/// Radar request centre and radius (metres) for a `radar-coverage` setting.
/// Measured Bright Sky server times: 100 km ≈ 8 s, 150 km ≈ 5–11 s,
/// 200 km ≈ 26 s, 300 km ≈ 60–100 s. "germany" centres on the country with
/// a 500 km radius (1001×1001 cell answer, ~140–180 s on first request,
/// faster when Bright Sky serves it from cache) — small enough to finish,
/// large enough that the square answer grid (rows ≈100–1100) covers all of
/// Germany including Sylt (~47–55°N, 6–15°E); 450 km still clips Sylt.
fn radar_request_for(coverage: &str, lat: f64, lon: f64) -> (&'static str, f64, f64, u32) {
    // Round to ~1 km so GPS jitter shares both Bright Sky's and our disk cache.
    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    match coverage {
        "100km" => ("100km", round2(lat), round2(lon), 100_000),
        "200km" => ("200km", round2(lat), round2(lon), 200_000),
        "germany" => ("germany", 51.0, 10.0, 500_000),
        _ => ("150km", round2(lat), round2(lon), 150_000),
    }
}

/// One line per failed background request; the UI stays quiet after the first toast.
fn log_fetch<T, E: std::fmt::Debug>(what: &str, result: &Result<Result<T, String>, E>) {
    match result {
        Ok(Err(error)) => eprintln!("regenschirm: {what}: {error}"),
        Err(error) => eprintln!("regenschirm: {what} task failed: {error:?}"),
        Ok(Ok(_)) => {}
    }
}

impl Ctx {
    /// Shared guard and generation bump for every background fetch. Returns
    /// `None` while the current generation is still in flight (coalescing pure
    /// repeats such as refresh-button spam).
    fn begin_fetch(
        &self,
        generation: &Cell<u64>,
        flying: &Cell<Option<u64>>,
    ) -> Option<u64> {
        if !self.state.borrow().have_location {
            return None;
        }
        self.fetch_gen.begin(generation, flying)
    }

    fn begin_fetch_supersede(
        &self,
        generation: &Cell<u64>,
        flying: &Cell<Option<u64>>,
    ) -> Option<u64> {
        if !self.state.borrow().have_location {
            return None;
        }
        self.fetch_gen.begin_supersede(generation, flying)
    }

    fn open_settings(&self, tiles_first: bool) {
        if self.settings_dialog.borrow().is_some() {
            return;
        }
        let Some(win) = self.win.upgrade() else { return; };
        let c = self.clone();
        let dialog = settings_window::build(
            &self.settings,
            &win,
            tiles_first,
            move || c.schedule_resolve(),
        );
        let slot = Rc::downgrade(&self.settings_dialog);
        dialog.connect_closed(move |_| {
            if let Some(slot) = slot.upgrade() {
                *slot.borrow_mut() = None;
            }
        });
        dialog.present(Some(&win));
        *self.settings_dialog.borrow_mut() = Some(dialog);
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
                self.set_location(lat, lon, place, false);
            } else {
                // Automatic is off but no city was chosen: never fall back to
                // the device location behind the user's back.
                self.clear_location();
                let msg = tr("Location unavailable. Choose a city in the settings.");
                self.toast(&msg);
                self.location_failed(&msg);
                self.open_settings(false);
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
                    c.set_location(loc.lat, loc.lon, place, true);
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
                        c.set_location(c.settings.double("city-lat"), c.settings.double("city-lon"), name, false);
                        c.toast(&msg);
                    } else {
                        // Keep the place that matches the data still on screen.
                        let have_location = c.state.borrow().have_location;
                        if have_location {
                            let place = c.state.borrow().place.clone();
                            c.city_label.set_text(&place);
                        }
                        c.toast(&msg);
                        if !have_location {
                            c.location_failed(&msg);
                            c.open_settings(false);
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
    fn set_rain(&self, nc: Option<&Nowcast>, units: &Units) {
        self.current.set_nowcast(nc, units);
        let Some(nc) = nc else {
            self.rain_btn.set_visible(false);
            return;
        };
        let tooltip = super::current::nowcast_text(Some(nc), units)
            .unwrap_or_else(|| tr("Dry for the next 2 hours"));
        self.rain_btn.set_tooltip_text(Some(&tooltip));
        self.rain_btn.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        let rain = matches!(nc, Nowcast::Raining { .. } | Nowcast::Starting { .. });
        if rain {
            self.rain_btn.add_css_class("accent");
            self.rain_btn.remove_css_class("dim-label");
        } else {
            self.rain_btn.remove_css_class("accent");
            self.rain_btn.add_css_class("dim-label");
        }
        self.rain_btn.set_visible(true);
    }

    /// Opens the historical weather dialog for the current place.
    fn open_history(&self) {
        let Some(win) = self.win.upgrade() else { return; };
        if win.visible_dialog().is_some() {
            return;
        }
        let (have_location, lat, lon, tz, place, units) = {
            let s = self.state.borrow();
            (s.have_location, s.lat, s.lon, s.tz.clone(), s.place.clone(), s.units)
        };
        if !have_location {
            return;
        }
        super::history::show_dialog(&win, lat, lon, tz, place, units);
    }

    /// Opens the full DWD weather situation collected in the hero teaser.
    fn show_report(&self) {
        let (report, units) = {
            let s = self.state.borrow();
            (s.report.clone(), s.units)
        };
        if let Some(report) = report {
            if let Some(win) = self.win.upgrade() {
                super::report::show_dialog(&win, &report, units);
            }
        }
    }

    /// Scrolls the dashboard to the radar and starts playback.
    fn show_radar(&self) {
        let adjustment = self.scrolled.vadjustment();
        if let Some(point) = self.map.section.root.compute_point(
            &self.scrolled,
            &gtk::graphene::Point::new(0.0, 0.0),
        ) {
            // point.y() is relative to the viewport, so add the current offset.
            adjustment.set_value(adjustment.value() + point.y() as f64);
        }
        self.map.play();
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
            s.automatic = false;
            s.place = tr("My location");
            s.current = None; s.weather = None; s.alerts = None;
            s.air = None; s.uv = None; s.sun = None; s.pressure = None;
            s.pollen = None; s.biowetter = None; s.fire_danger = None;
            s.report = None; s.report_state = None;
            s.rain_nowcast = None; s.storm_nowcast = None;
            s.t_current = None; s.t_weather = None; s.t_alerts = None; s.t_radar = None;
            s.t_radar_ok = None; s.t_storms = None; s.t_storms_ok = None;
            s.t_warning_map = None; s.t_warning_map_ok = None;
            s.t_air = None; s.t_uv = None; s.t_sun = None; s.t_pressure = None;
            s.t_pollen = None; s.t_biowetter = None; s.t_fire_danger = None; s.t_report = None;
            s.air_error_shown = false; s.sun_error_shown = false;
            s.offline_toast_shown = false;
        }
        self.set_place(&tr("My location"));
        self.history_btn.set_sensitive(false);
        let units = self.state.borrow().units;
        self.set_rain(None, &units);
        self.current.set_storm_nowcast(None, &units);
        self.current.clear_tiles();
        self.current.set_report(None);
        if let Some(win) = self.win.upgrade() {
            set_weather_bg(&win, false, None);
        }
        self.map.update(Vec::new());
        self.map.update_storms(storms::StormData::default());
        self.map.update_warnings(warning_map::WarningMap::default());
    }

    fn set_location(&self, lat: f64, lon: f64, place: String, automatic: bool) {
        // Invalidate any location lookup still in flight.
        self.loc_gen.set(self.loc_gen.get() + 1);
        self.clear_location();
        {
            let mut s = self.state.borrow_mut();
            s.lat = lat; s.lon = lon; s.place = place.clone(); s.have_location = true;
            s.automatic = automatic;
        }
        self.set_place(&place);
        self.history_btn.set_sensitive(true);
        self.sync_widget_config(automatic.then_some((lat, lon, place.as_str())));
        self.map.set_location(lat, lon);
        self.load_cached(lat, lon);
        self.refresh_all();
    }

    /// Shows the last good responses immediately, so a start in a tunnel or a
    /// failed refresh never replaces the dashboard with empty sections.
    fn load_cached(&self, lat: f64, lon: f64) {
        let ttl = crate::cache::MAX_AGE_SECS;
        macro_rules! cached {
            ($name:literal, $ty:ty, $apply:expr) => {
                let apply: fn(&mut State, $ty, SystemTime) = $apply;
                if let Some((value, saved)) = crate::cache::load::<$ty>($name, lat, lon, ttl) {
                    apply(&mut self.state.borrow_mut(), value, saved);
                }
            };
        }
        cached!("current", api::CurrentResponse, |s, v, t| {
            s.current = Some(v);
            s.t_current = Some(t);
        });
        cached!("weather", api::WeatherResponse, |s, v, t| {
            s.weather = Some(v);
            s.t_weather = Some(t);
        });
        cached!("alerts", api::AlertsResponse, |s, v, t| {
            s.report_state = v.location.as_ref().and_then(|l| l.state.clone());
            s.alerts = Some(v);
            s.t_alerts = Some(t);
        });
        cached!("air", air::AirResponse, |s, v, t| {
            s.air = Some(v);
            s.t_air = Some(t);
        });
        cached!("sun", sun::SunResponse, |s, v, t| {
            s.sun = Some(v);
            s.t_sun = Some(t);
        });
        cached!("pressure", pressure::Analysis, |s, v, t| {
            s.pressure = Some(v);
            s.t_pressure = Some(t);
        });
        cached!("pollen", pollen::PollenReport, |s, v, t| {
            s.pollen = Some(v);
            s.t_pollen = Some(t);
        });
        cached!("uv", uv::DwdUvReport, |s, v, t| {
            s.uv = Some(v);
            s.t_uv = Some(t);
        });
        cached!("biowetter", biowetter::BiowetterReport, |s, v, t| {
            s.biowetter = Some(v);
            s.t_biowetter = Some(t);
        });
        cached!("fire_danger", fire_danger::FireDangerReport, |s, v, t| {
            s.fire_danger = Some(v);
            s.t_fire_danger = Some(t);
        });
        cached!("report", report::DwdReport, |s, v, t| {
            s.report = Some(v);
            s.t_report = Some(t);
        });
        self.render_all();
    }

    fn sync_widget_config(&self, last_auto: Option<(f64, f64, &str)>) {
        crate::widget::write_config(&self.settings, last_auto);
    }

    fn refresh_all(&self) {
        self.fetch_current();
        self.fetch_weather();
        self.fetch_alerts();
        self.fetch_radar(false);
        self.fetch_storms();
        self.fetch_warning_map();
        self.fetch_air();
        self.fetch_uv(true);
        self.fetch_sun();
        self.fetch_pressure(true);
        self.fetch_pollen(true);
        self.fetch_biowetter(true);
        self.fetch_fire_danger(true);
        self.fetch_report(false);
    }

    fn check_ttl(&self) {
        // While the window is hidden, background.rs handles warnings and rain;
        // don't pull the full dashboard (and 300 km radar) every few minutes.
        let Some(win) = self.win.upgrade() else { return; };
        if !win.is_visible() || !self.state.borrow().have_location { return; }
        // SystemTime counts suspend time; Instant (CLOCK_MONOTONIC) does not,
        // so a laptop waking from sleep would keep stale data.
        let stale = |t: Option<SystemTime>, secs: u64| {
            t.and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|age| age.as_secs() > secs)
                .unwrap_or(true)
        };
        let s = self.state.borrow();
        let (c, w, a, r, st, wm) = (
            stale(s.t_current, 600),
            stale(s.t_weather, 1800),
            stale(s.t_alerts, 600),
            stale(s.t_radar, 300),
            stale(s.t_storms, 300),
            stale(s.t_warning_map, 600),
        );
        // Sun times go stale at local midnight, not after a fixed interval.
        // Compare the fetch time, not the API date: that date is in the
        // selected city's time zone and would flip-flop for distant cities.
        let today = chrono::Local::now().date_naive();
        let sun_old = s.t_sun
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).date_naive() != today)
            .unwrap_or(false);
        let (air, uv_stale, sun, pressure, pollen_stale, bio_stale, fire_stale, rep_stale) = (
            stale(s.t_air, 3600),
            stale(s.t_uv, 3 * 3600),
            stale(s.t_sun, 21600) || sun_old,
            stale(s.t_pressure, 3600),
            stale(s.t_pollen, 3 * 3600),
            stale(s.t_biowetter, 3 * 3600),
            stale(s.t_fire_danger, 6 * 3600),
            stale(s.t_report, 3600),
        );
        drop(s);
        if c { self.fetch_current(); }
        if w { self.fetch_weather(); }
        if a { self.fetch_alerts(); }
        if r { self.fetch_radar(false); }
        if st { self.fetch_storms(); }
        if wm { self.fetch_warning_map(); }
        if air { self.fetch_air(); }
        if uv_stale { self.fetch_uv(false); }
        if sun { self.fetch_sun(); }
        if pressure { self.fetch_pressure(false); }
        if pollen_stale { self.fetch_pollen(false); }
        if bio_stale { self.fetch_biowetter(false); }
        if fire_stale { self.fetch_fire_danger(false); }
        if rep_stale { self.fetch_report(false); }
    }

    fn apply_weather_bg(&self) {
        let icon = self
            .state
            .borrow()
            .current
            .as_ref()
            .and_then(|c| c.weather.icon.clone());
        if let Some(win) = self.win.upgrade() {
            set_weather_bg(&win, self.settings.boolean("weather-background"), icon.as_deref());
        }
    }

    fn render_all(&self) {
        let pollen_filter = PollenKind::from_keys(&self.settings.strv("pollen-filter"));
        let s = self.state.borrow();
        let units = s.units;
        let today = today_range(s.weather.as_ref());
        if let Some(c) = &s.current {
            self.current.update(
                c,
                s.air.as_ref(),
                s.uv.as_ref(),
                s.sun.as_ref(),
                s.pressure.as_ref(),
                s.pollen.as_ref(),
                s.biowetter.as_ref(),
                s.fire_danger.as_ref(),
                today,
                &pollen_filter,
                &self.settings,
                &units,
            );
        }
        self.current.set_nowcast(s.rain_nowcast.as_ref(), &units);
        self.current.set_storm_nowcast(s.storm_nowcast.as_ref(), &units);
        if let Some(w) = &s.weather {
            self.hourly.update(&w.weather, &units);
            self.daily.update(&w.weather, &units);
        }
        if let Some(a) = &s.alerts { self.alerts.update(a, &units); }
        self.current.set_report(s.report.as_ref());
        self.set_place(&s.place);
        drop(s);
        self.apply_weather_bg();
    }

    /// Rebuild the dashboard after current weather, air or sun data changes.
    /// Coalesced onto an idle callback: at startup a dozen fetch completions
    /// land in the same main-loop turn and must rebuild the tiles only once.
    fn render_current(&self) {
        if self.render_pending.replace(true) {
            return;
        }
        let c = self.clone();
        glib::idle_add_local_once(move || {
            c.render_pending.set(false);
            if c.win.upgrade().is_some() {
                c.render_current_now();
            }
        });
    }

    fn render_current_now(&self) {
        let pollen_filter = PollenKind::from_keys(&self.settings.strv("pollen-filter"));
        let s = self.state.borrow();
        let today = today_range(s.weather.as_ref());
        if let Some(c) = &s.current {
            self.current.update(
                c,
                s.air.as_ref(),
                s.uv.as_ref(),
                s.sun.as_ref(),
                s.pressure.as_ref(),
                s.pollen.as_ref(),
                s.biowetter.as_ref(),
                s.fire_danger.as_ref(),
                today,
                &pollen_filter,
                &self.settings,
                &s.units,
            );
        }
        drop(s);
        self.apply_weather_bg();
    }

    fn fetch_current(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.current, &self.fetch_gen.current_flying) else { return; };
        // Mark the attempt now so a focus change cannot start a second request.
        self.state.borrow_mut().t_current = Some(SystemTime::now());
        // Cached data stays on screen while the refresh runs.
        if self.state.borrow().current.is_none() {
            self.current.section.loading();
        }
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::current_weather(lat, lon, &tz)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.current_flying, generation);
            if c.fetch_gen.current.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("current", lat, lon, &resp);
                    {
                        let mut s = c.state.borrow_mut();
                        s.current = Some(resp);
                        s.t_current = Some(SystemTime::now());
                        s.offline_toast_shown = false;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("current weather", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_current = retry_after(600);
                        let had = s.current.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        (had, notify)
                    };
                    if had {
                        c.render_current();
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        // The tiles sit outside the section, so their old values
                        // would survive the error state.
                        c.current.clear_tiles();
                        let cc = c.clone();
                        c.current.section.error(&tr("Could not load current weather"), move || cc.fetch_current());
                    }
                }
            }
        });
    }

    fn fetch_weather(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.weather, &self.fetch_gen.weather_flying) else { return; };
        self.state.borrow_mut().t_weather = Some(SystemTime::now());
        if self.state.borrow().weather.is_none() {
            self.hourly.section.loading();
            self.daily.section.loading();
        }
        let start = day_start(chrono::Local::now());
        let date = start.to_rfc3339();
        let last = (start + chrono::Duration::days(10)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::weather(lat, lon, &date, &last, &tz)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.weather_flying, generation);
            if c.fetch_gen.weather.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("weather", lat, lon, &resp);
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.weather = Some(resp.clone());
                        s.t_weather = Some(SystemTime::now());
                        s.offline_toast_shown = false;
                        s.units
                    };
                    c.hourly.update(&resp.weather, &units);
                    c.daily.update(&resp.weather, &units);
                    // The hero card takes today's high/low from the forecast.
                    c.render_current();
                }
                other => {
                    log_fetch("forecast", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_weather = retry_after(1800);
                        let had = s.weather.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        (had, notify)
                    };
                    if had {
                        let (units, weather) = {
                            let s = c.state.borrow();
                            (s.units, s.weather.clone())
                        };
                        if let Some(weather) = weather {
                            c.hourly.update(&weather.weather, &units);
                            c.daily.update(&weather.weather, &units);
                        }
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        let cc1 = c.clone();
                        let cc2 = c.clone();
                        c.hourly.section.error(&tr("Could not load the forecast"), move || cc1.fetch_weather());
                        c.daily.section.error(&tr("Could not load the forecast"), move || cc2.fetch_weather());
                    }
                }
            }
        });
    }

    fn fetch_alerts(&self) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.alerts, &self.fetch_gen.alerts_flying) else { return; };
        self.state.borrow_mut().t_alerts = Some(SystemTime::now());
        if self.state.borrow().alerts.is_none() {
            self.alerts.section.loading();
        }
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::alerts(lat, lon, &tz)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.alerts_flying, generation);
            if c.fetch_gen.alerts.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("alerts", lat, lon, &resp);
                    let new_state = resp.location.as_ref().and_then(|l| l.state.clone());
                    let (units, place, refetch_report) = {
                        let mut s = c.state.borrow_mut();
                        if let Some(p) = place_from_alerts(s.automatic, &resp) { s.place = p; }
                        let prev_region = report::region_for(s.report_state.as_deref(), lat, lon);
                        let next_region = report::region_for(new_state.as_deref(), lat, lon);
                        let loaded_region = s.report.as_ref().map(|r| r.region.as_str());
                        let state_changed = next_region.is_some()
                            && (next_region != prev_region
                                || loaded_region.is_some_and(|r| Some(r) != next_region));
                        if new_state.is_some() { s.report_state = new_state; }
                        s.alerts = Some(resp.clone());
                        s.t_alerts = Some(SystemTime::now());
                        s.offline_toast_shown = false;
                        (s.units, s.place.clone(), state_changed)
                    };
                    c.set_place(&place);
                    c.alerts.update(&resp, &units);
                    if refetch_report {
                        // The in-flight report (if any) is for the old region.
                        c.fetch_report(true);
                    }
                }
                other => {
                    log_fetch("warnings", &other);
                    let (had, notify, units) = {
                        let mut s = c.state.borrow_mut();
                        s.t_alerts = retry_after(600);
                        let had = s.alerts.is_some();
                        let notify = had && !s.offline_toast_shown;
                        if notify { s.offline_toast_shown = true; }
                        (had, notify, s.units)
                    };
                    if had {
                        let alerts = c.state.borrow().alerts.clone();
                        if let Some(alerts) = alerts {
                            c.alerts.update(&alerts, &units);
                        }
                        if notify { c.toast(&tr("Offline — showing the last data")); }
                    } else {
                        let cc = c.clone();
                        c.alerts.section.error(&tr("Could not load warnings"), move || cc.fetch_alerts());
                    }
                }
            }
        });
    }

    fn fetch_air(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.air, &self.fetch_gen.air_flying) else { return; };
        self.state.borrow_mut().t_air = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = air::fetch(lat, lon)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.air_flying, generation);
            if c.fetch_gen.air.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("air", lat, lon, &resp);
                    {
                        let mut s = c.state.borrow_mut();
                        s.air = Some(resp);
                        s.t_air = Some(SystemTime::now());
                        s.air_error_shown = false;
                        s.offline_toast_shown = false;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("air quality", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_air = retry_after(3600);
                        let had = s.air.is_some();
                        let notify = if had { !s.offline_toast_shown } else { !s.air_error_shown };
                        if had && notify { s.offline_toast_shown = true; }
                        if !had { s.air_error_shown = true; }
                        (had, notify)
                    };
                    if notify {
                        c.toast(&tr(if had {
                            "Offline — showing the last data"
                        } else {
                            "Could not load air quality"
                        }));
                    }
                    c.render_current();
                }
            }
        });
    }

    fn fetch_sun(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.sun, &self.fetch_gen.sun_flying) else { return; };
        self.state.borrow_mut().t_sun = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = sun::fetch(lat, lon)?;
                Ok::<_, String>(resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.sun_flying, generation);
            if c.fetch_gen.sun.get() != generation { return; }
            match res {
                Ok(Ok(resp)) => {
                    crate::cache::save("sun", lat, lon, &resp);
                    {
                        let mut s = c.state.borrow_mut();
                        s.sun = Some(resp);
                        s.t_sun = Some(SystemTime::now());
                        s.sun_error_shown = false;
                        s.offline_toast_shown = false;
                    }
                    c.render_current();
                }
                other => {
                    log_fetch("sun and moon", &other);
                    let (had, notify) = {
                        let mut s = c.state.borrow_mut();
                        s.t_sun = retry_after(21600);
                        let had = s.sun.is_some();
                        let notify = if had { !s.offline_toast_shown } else { !s.sun_error_shown };
                        if had && notify { s.offline_toast_shown = true; }
                        if !had { s.sun_error_shown = true; }
                        (had, notify)
                    };
                    if notify {
                        c.toast(&tr(if had {
                            "Offline — showing the last data"
                        } else {
                            "Could not load the sun and moon data"
                        }));
                    }
                    c.render_current();
                }
            }
        });
    }

    /// Shared fetch path for the slow DWD tiles: cache, TTL, generation guard,
    /// retry backoff, and clearing the tile when the feed has no data here.
    /// `force` (manual refresh) bypasses the fresh check, but not the
    /// in-flight guard.
    fn fetch_simple<T, F, S>(
        &self,
        pick_gen: fn(&FetchGen) -> &Cell<u64>,
        pick_flying: fn(&FetchGen) -> &Cell<Option<u64>>,
        force: bool,
        cache_name: &'static str,
        ttl_secs: u64,
        fresh: impl Fn(&State) -> bool,
        fetch: F,
        store: S,
        mark: fn(&mut State, Option<SystemTime>),
    ) where
        T: Serialize + Send + 'static,
        F: FnOnce(f64, f64) -> api::ApiResult<Option<T>> + Send + 'static,
        S: FnOnce(&mut State, Option<T>) + 'static,
    {
        if !force && fresh(&self.state.borrow()) { return; }
        let Some(next) = self.begin_fetch(pick_gen(&self.fetch_gen), pick_flying(&self.fetch_gen)) else { return; };
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        mark(&mut self.state.borrow_mut(), Some(SystemTime::now()));
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || fetch(lat, lon)).await;
            c.fetch_gen.finish(pick_flying(&c.fetch_gen), next);
            if pick_gen(&c.fetch_gen).get() != next { return; }
            match res {
                Ok(Ok(Some(value))) => {
                    crate::cache::save(cache_name, lat, lon, &value);
                    store(&mut c.state.borrow_mut(), Some(value));
                    mark(&mut c.state.borrow_mut(), Some(SystemTime::now()));
                    c.render_current();
                }
                Ok(Ok(None)) => {
                    // Outside DWD coverage or out of season: clear the tile and
                    // wait a full TTL instead of retrying every two minutes.
                    store(&mut c.state.borrow_mut(), None);
                    mark(&mut c.state.borrow_mut(), Some(SystemTime::now()));
                    c.render_current();
                }
                other => {
                    log_fetch(cache_name, &other);
                    mark(&mut c.state.borrow_mut(), retry_after(ttl_secs));
                }
            }
        });
    }

    fn fetch_pressure(&self, force: bool) {
        self.fetch_simple(
            |g| &g.pressure,
            |g| &g.pressure_flying,
            force,
            "pressure",
            3600,
            |s| s.pressure.is_some() && is_fresh(s.t_pressure, 3600),
            |lat, lon| pressure::fetch(lat, lon).map(Some),
            |s, value| s.pressure = value,
            |s, time| s.t_pressure = time,
        );
    }

    fn fetch_pollen(&self, force: bool) {
        self.fetch_simple(
            |g| &g.pollen,
            |g| &g.pollen_flying,
            force,
            "pollen",
            3 * 3600,
            |s| s.pollen.is_some() && is_fresh(s.t_pollen, 3 * 3600),
            |lat, lon| pollen::fetch(lat, lon),
            |s, value| s.pollen = value,
            |s, time| s.t_pollen = time,
        );
    }

    fn fetch_radar(&self, supersede: bool) {
        let (lat, lon, tz) = { let s = self.state.borrow(); (s.lat, s.lon, s.tz.clone()) };
        let generation = if supersede {
            self.begin_fetch_supersede(&self.fetch_gen.radar, &self.fetch_gen.radar_flying)
        } else {
            self.begin_fetch(&self.fetch_gen.radar, &self.fetch_gen.radar_flying)
        };
        let Some(generation) = generation else { return; };
        let coverage = self.settings.string("radar-coverage");
        let (bucket, req_lat, req_lon, distance) = radar_request_for(&coverage, lat, lon);
        let cache_name = format!("radar_{bucket}");
        // Show the spinner until a first set of frames has ever loaded, and
        // mark the attempt so a focus change cannot start a second request.
        let first = {
            let mut s = self.state.borrow_mut();
            let first = s.t_radar_ok.is_none();
            s.t_radar = Some(SystemTime::now());
            first
        };
        if first { self.map.section.loading(); }
        if first || supersede {
            let c = self.clone();
            let cache_name = cache_name.clone();
            glib::MainContext::default().spawn_local(async move {
                let cached = gio::spawn_blocking(move || {
                    let (resp, saved) = crate::cache::load::<api::RadarResponse>(
                        &cache_name,
                        req_lat,
                        req_lon,
                        RADAR_CACHE_TTL_SECS,
                    )?;
                    if resp.radar.is_empty() { return None; }
                    let frames = radar::decode_all(&resp).ok()?;
                    Some((frames, saved))
                })
                .await
                .ok()
                .flatten();
                // Only apply while this generation's live request is still in flight.
                if c.fetch_gen.radar.get() != generation
                    || c.fetch_gen.radar_flying.get() != Some(generation)
                {
                    return;
                }
                if let Some((frames, saved)) = cached {
                    let nc = radar::nowcast(&frames, lat, lon, chrono::Utc::now());
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.t_radar_ok = Some(saved);
                        s.rain_nowcast = nc;
                        s.units
                    };
                    c.set_rain(nc.as_ref(), &units);
                    c.map.update(frames);
                }
            });
        }
        let now = chrono::Local::now();
        // Align the window to 5-minute frame boundaries: identical parameters
        // within a bucket let Bright Sky serve its cached answer instead of
        // rebuilding the grid for every refresh.
        let floor5 = |t: chrono::DateTime<chrono::Local>| {
            t - chrono::Duration::minutes((t.minute() % 5) as i64)
                - chrono::Duration::seconds(t.second() as i64)
                - chrono::Duration::nanoseconds(t.nanosecond() as i64)
        };
        let date = floor5(now - chrono::Duration::hours(2)).to_rfc3339();
        let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || {
                let resp = api::radar(req_lat, req_lon, distance, &date, &last, &tz)?;
                if !resp.radar.is_empty() {
                    crate::cache::save(&cache_name, req_lat, req_lon, &resp);
                }
                radar::decode_all(&resp)
            }).await;
            c.fetch_gen.finish(&c.fetch_gen.radar_flying, generation);
            if c.fetch_gen.radar.get() != generation { return; }
            match res {
                Ok(Ok(frames)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_radar = Some(SystemTime::now());
                        s.t_radar_ok = s.t_radar;
                    }
                    let nc = radar::nowcast(&frames, lat, lon, chrono::Utc::now());
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.rain_nowcast = nc;
                        s.units
                    };
                    c.set_rain(nc.as_ref(), &units);
                    c.map.update(frames);
                }
                // Keep the last good frames and retry on the normal TTL instead
                // of re-requesting the big radar grid every minute.
                other => {
                    log_fetch("radar", &other);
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
                    if stale {
                        let units = {
                            let mut s = c.state.borrow_mut();
                            s.rain_nowcast = None;
                            s.units
                        };
                        c.set_rain(None, &units);
                    }
                    if first {
                        let cc = c.clone();
                        c.map.section.error(&tr("Could not load the radar"), move || cc.fetch_radar(false));
                    }
                }
            }
        });
    }

    fn fetch_storms(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.storms, &self.fetch_gen.storms_flying) else { return; };
        self.state.borrow_mut().t_storms = Some(SystemTime::now());
        let now = chrono::Utc::now();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || storms::fetch(lat, lon, now)).await;
            c.fetch_gen.finish(&c.fetch_gen.storms_flying, generation);
            if c.fetch_gen.storms.get() != generation { return; }
            match res {
                Ok(Ok(data)) => {
                    let storm_nc = data.nowcast(
                        lat,
                        lon,
                        chrono::Utc::now(),
                        *chrono::Local::now().offset(),
                    );
                    let units = {
                        let mut s = c.state.borrow_mut();
                        s.storm_nowcast = storm_nc;
                        s.t_storms = Some(SystemTime::now());
                        s.t_storms_ok = s.t_storms;
                        s.units
                    };
                    c.current.set_storm_nowcast(storm_nc.as_ref(), &units);
                    c.map.update_storms(data);
                }
                other => {
                    log_fetch("storms", &other);
                    let (stale, units) = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_storms_ok
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 20 * 60)
                            .unwrap_or(true);
                        s.t_storms = Some(SystemTime::now());
                        if stale {
                            s.storm_nowcast = None;
                        }
                        (stale, s.units)
                    };
                    if stale {
                        c.current.set_storm_nowcast(None, &units);
                        c.map.update_storms(storms::StormData::default());
                    }
                }
            }
        });
    }

    fn fetch_warning_map(&self) {
        let (lat, lon) = { let s = self.state.borrow(); (s.lat, s.lon) };
        let Some(generation) = self.begin_fetch(&self.fetch_gen.warning_map, &self.fetch_gen.warning_map_flying) else { return; };
        self.state.borrow_mut().t_warning_map = Some(SystemTime::now());
        let now = chrono::Utc::now();
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || warning_map::fetch(lat, lon, now)).await;
            c.fetch_gen.finish(&c.fetch_gen.warning_map_flying, generation);
            if c.fetch_gen.warning_map.get() != generation { return; }
            match res {
                Ok(Ok(data)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.t_warning_map = Some(SystemTime::now());
                        s.t_warning_map_ok = s.t_warning_map;
                    }
                    c.map.update_warnings(data);
                }
                other => {
                    log_fetch("warning map", &other);
                    let stale = {
                        let mut s = c.state.borrow_mut();
                        let stale = s.t_warning_map_ok
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .map(|age| age.as_secs() > 30 * 60)
                            .unwrap_or(true);
                        s.t_warning_map = Some(SystemTime::now());
                        stale
                    };
                    if stale {
                        c.map.update_warnings(warning_map::WarningMap::default());
                    }
                }
            }
        });
    }

    fn fetch_uv(&self, force: bool) {
        self.fetch_simple(
            |g| &g.uv,
            |g| &g.uv_flying,
            force,
            "uv",
            3 * 3600,
            |s| s.uv.is_some() && is_fresh(s.t_uv, 3 * 3600),
            |lat, lon| uv::fetch(lat, lon),
            |s, value| s.uv = value,
            |s, time| s.t_uv = time,
        );
    }

    fn fetch_biowetter(&self, force: bool) {
        self.fetch_simple(
            |g| &g.biowetter,
            |g| &g.biowetter_flying,
            force,
            "biowetter",
            3 * 3600,
            |s| s.biowetter.is_some() && is_fresh(s.t_biowetter, 3 * 3600),
            |lat, lon| biowetter::fetch(lat, lon),
            |s, value| s.biowetter = value,
            |s, time| s.t_biowetter = time,
        );
    }

    fn fetch_fire_danger(&self, force: bool) {
        self.fetch_simple(
            |g| &g.fire_danger,
            |g| &g.fire_danger_flying,
            force,
            "fire_danger",
            6 * 3600,
            |s| s.fire_danger.is_some() && is_fresh(s.t_fire_danger, 6 * 3600),
            |lat, lon| fire_danger::fetch(lat, lon),
            |s, value| s.fire_danger = value,
            |s, time| s.t_fire_danger = time,
        );
    }

    fn fetch_report(&self, supersede: bool) {
        let (lat, lon, state_name) = {
            let s = self.state.borrow();
            (s.lat, s.lon, s.report_state.clone())
        };
        let generation = if supersede {
            self.begin_fetch_supersede(&self.fetch_gen.report, &self.fetch_gen.report_flying)
        } else {
            self.begin_fetch(&self.fetch_gen.report, &self.fetch_gen.report_flying)
        };
        let Some(generation) = generation else { return; };
        self.state.borrow_mut().t_report = Some(SystemTime::now());
        let c = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let res = gio::spawn_blocking(move || report::fetch(lat, lon, state_name.as_deref())).await;
            c.fetch_gen.finish(&c.fetch_gen.report_flying, generation);
            if c.fetch_gen.report.get() != generation { return; }
            match res {
                Ok(Ok(Some(rep))) => {
                    crate::cache::save("report", lat, lon, &rep);
                    {
                        let mut s = c.state.borrow_mut();
                        s.report = Some(rep.clone());
                        s.t_report = Some(SystemTime::now());
                    }
                    c.current.set_report(Some(&rep));
                }
                Ok(Ok(None)) => {
                    {
                        let mut s = c.state.borrow_mut();
                        s.report = None;
                        s.t_report = Some(SystemTime::now());
                    }
                    c.current.set_report(None);
                }
                other => {
                    log_fetch("weather report", &other);
                    c.state.borrow_mut().t_report = retry_after(3600);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_city_keeps_its_name() {
        let alerts: api::AlertsResponse =
            serde_json::from_str(include_str!("../../tests/fixtures/alerts.json")).unwrap();
        assert_eq!(place_from_alerts(true, &alerts).as_deref(), Some("Berl. - Mitte"));
        assert_eq!(place_from_alerts(false, &alerts), None);
    }

    #[test]
    fn radar_coverage_maps_to_request_centre_and_radius() {
        assert_eq!(radar_request_for("100km", 52.0, 8.0), ("100km", 52.0, 8.0, 100_000));
        assert_eq!(radar_request_for("150km", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
        assert_eq!(radar_request_for("200km", 52.0191005, 8.531007), ("200km", 52.02, 8.53, 200_000));
        // Whole Germany: centred on the country at the largest practical radius.
        assert_eq!(radar_request_for("germany", 52.0, 8.0), ("germany", 51.0, 10.0, 500_000));
        // Unknown/legacy values fall back to the fast default at the user location.
        assert_eq!(radar_request_for("bogus", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
        assert_eq!(radar_request_for("", 52.0, 8.0), ("150km", 52.0, 8.0, 150_000));
    }

    #[test]
    fn today_starts_at_local_midnight() {
        let evening = api::parse_ts("2026-12-02T21:37:12+01:00").unwrap();
        assert_eq!(day_start(evening).to_rfc3339(), "2026-12-02T00:00:00+01:00");
        let midnight = api::parse_ts("2026-12-02T00:00:00+01:00").unwrap();
        assert_eq!(day_start(midnight), midnight);
    }
}
