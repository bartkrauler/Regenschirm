//! Main window: layout, shared state, and lifecycle wiring for the dashboard.
//!
//! All per-window data lives in `State` behind an `Rc<RefCell<...>>` owned by
//! `Ctx`; only GTK main-thread code mutates it. Responsibilities are split:
//! - this file builds the adaptive layout, wires widgets/actions and cleans up
//!   signals on destroy;
//! - `window_fetch.rs` performs background fetches and TTL checks, writing
//!   results back into `State` on the main thread;
//! - `window_location.rs` resolves the active place, manages the location
//!   popover/saved places and capability gating;
//! - `window_render.rs` projects `State` into section widgets, footer and
//!   weather-tinted window background.

use super::alerts::AlertsSection;
use super::current::CurrentSection;
use super::daily::DailySection;
use super::hourly::HourlySection;
use super::map::MapSection;
use super::settings_window;
use super::window_location::{location_popover, widget_place};
use super::window_render::apply_color_scheme;
use crate::air;
use crate::api;
use crate::avalanche;
use crate::biowetter;
use crate::fire_danger;
use crate::flood;
use crate::i18n::tr;
use crate::pollen;
use crate::pressure;
use crate::radar::Nowcast;
use crate::report;
use crate::settings::Settings;
use crate::storms;
use crate::sun;
use crate::units::Units;
use crate::uv;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::SystemTime;

/// Everything displayed for the current place. `t_*` fields track fetch
/// freshness/backoff and `*_ok` fields the last successful update (used to
/// expire stale data conservatively).
pub(super) struct State {
    pub(super) lat: f64,
    pub(super) lon: f64,
    pub(super) place: String,
    pub(super) place_state: Option<String>,
    pub(super) place_country: Option<String>,
    /// The place name was resolved (manual city or reverse geocode).
    pub(super) place_resolved: bool,
    pub(super) used_nominatim: bool,
    pub(super) have_location: bool,
    /// The place came from the device, not from a city the user picked.
    pub(super) automatic: bool,
    /// The automatic fix came from the IP fallback, not the system location.
    pub(super) ip_location: bool,
    /// Last automatic location resolution, for the periodic re-check.
    pub(super) t_location: Option<SystemTime>,
    pub(super) units: Units,
    pub(super) tz: String,
    pub(super) current: Option<api::CurrentResponse>,
    pub(super) weather: Option<api::WeatherResponse>,
    pub(super) alerts: Option<api::AlertsResponse>,
    pub(super) air: Option<air::AirResponse>,
    pub(super) uv: Option<uv::DwdUvReport>,
    pub(super) sun: Option<sun::SunResponse>,
    pub(super) pressure: Option<pressure::Analysis>,
    pub(super) pollen: Option<pollen::PollenReport>,
    pub(super) biowetter: Option<biowetter::BiowetterReport>,
    pub(super) fire_danger: Option<fire_danger::FireDangerReport>,
    pub(super) flood: Option<flood::FloodReport>,
    pub(super) avalanche: Option<avalanche::AvalancheReport>,
    pub(super) aurora: Option<regenschirm_core::aurora::AuroraReport>,
    pub(super) climate: Option<regenschirm_core::climate::Normals>,
    pub(super) report: Option<report::DwdReport>,
    pub(super) report_state: Option<String>,
    pub(super) rain_nowcast: Option<Nowcast>,
    pub(super) rain_samples: Option<Vec<(chrono::DateTime<chrono::FixedOffset>, i16)>>,
    pub(super) storm_nowcast: Option<storms::StormNowcast>,
    pub(super) t_current: Option<SystemTime>,
    pub(super) t_weather: Option<SystemTime>,
    pub(super) t_alerts: Option<SystemTime>,
    pub(super) t_alerts_ok: Option<SystemTime>,
    pub(super) alerts_failed: bool,
    pub(super) t_radar: Option<SystemTime>,
    pub(super) t_radar_ok: Option<SystemTime>,
    pub(super) t_storms: Option<SystemTime>,
    pub(super) t_storms_ok: Option<SystemTime>,
    pub(super) t_warning_map: Option<SystemTime>,
    pub(super) t_warning_map_ok: Option<SystemTime>,
    pub(super) t_air: Option<SystemTime>,
    pub(super) t_uv: Option<SystemTime>,
    pub(super) t_sun: Option<SystemTime>,
    pub(super) t_pressure: Option<SystemTime>,
    pub(super) t_pollen: Option<SystemTime>,
    pub(super) t_biowetter: Option<SystemTime>,
    pub(super) t_fire_danger: Option<SystemTime>,
    pub(super) t_flood: Option<SystemTime>,
    pub(super) t_avalanche: Option<SystemTime>,
    pub(super) t_aurora: Option<SystemTime>,
    pub(super) t_aurora_ok: Option<SystemTime>,
    pub(super) t_climate: Option<SystemTime>,
    pub(super) t_report: Option<SystemTime>,
    pub(super) t_report_ok: Option<SystemTime>,
    pub(super) air_error_shown: bool,
    pub(super) sun_error_shown: bool,
    pub(super) offline_toast_shown: bool,
}

/// Monotonic request ids; only the newest request per source may update state.
/// `*_flying` holds the generation currently in flight, so a repeated manual
/// refresh does not start a second download whose result would be discarded.
#[derive(Default)]
pub(super) struct FetchGen {
    pub(super) current: Cell<u64>,
    pub(super) weather: Cell<u64>,
    pub(super) alerts: Cell<u64>,
    pub(super) radar: Cell<u64>,
    pub(super) storms: Cell<u64>,
    pub(super) warning_map: Cell<u64>,
    pub(super) air: Cell<u64>,
    pub(super) uv: Cell<u64>,
    pub(super) sun: Cell<u64>,
    pub(super) pressure: Cell<u64>,
    pub(super) pollen: Cell<u64>,
    pub(super) biowetter: Cell<u64>,
    pub(super) fire_danger: Cell<u64>,
    pub(super) flood: Cell<u64>,
    pub(super) avalanche: Cell<u64>,
    pub(super) aurora: Cell<u64>,
    pub(super) climate: Cell<u64>,
    pub(super) report: Cell<u64>,
    pub(super) current_flying: Cell<Option<u64>>,
    pub(super) weather_flying: Cell<Option<u64>>,
    pub(super) alerts_flying: Cell<Option<u64>>,
    pub(super) radar_flying: Cell<Option<u64>>,
    pub(super) storms_flying: Cell<Option<u64>>,
    pub(super) warning_map_flying: Cell<Option<u64>>,
    pub(super) air_flying: Cell<Option<u64>>,
    pub(super) uv_flying: Cell<Option<u64>>,
    pub(super) sun_flying: Cell<Option<u64>>,
    pub(super) pressure_flying: Cell<Option<u64>>,
    pub(super) pollen_flying: Cell<Option<u64>>,
    pub(super) biowetter_flying: Cell<Option<u64>>,
    pub(super) fire_danger_flying: Cell<Option<u64>>,
    pub(super) flood_flying: Cell<Option<u64>>,
    pub(super) avalanche_flying: Cell<Option<u64>>,
    pub(super) aurora_flying: Cell<Option<u64>>,
    pub(super) climate_flying: Cell<Option<u64>>,
    pub(super) report_flying: Cell<Option<u64>>,
}

impl FetchGen {
    /// Supersede every in-flight fetch and forget which requests are flying.
    /// Used when the location changes or the window is destroyed.
    pub(super) fn invalidate(&self) {
        for g in [
            &self.current, &self.weather, &self.alerts, &self.radar,
            &self.storms, &self.warning_map, &self.air, &self.uv, &self.sun,
            &self.pressure, &self.pollen, &self.biowetter, &self.fire_danger,
            &self.flood, &self.avalanche, &self.aurora, &self.climate, &self.report,
        ] {
            g.set(g.get() + 1);
        }
        for f in [
            &self.current_flying, &self.weather_flying, &self.alerts_flying,
            &self.radar_flying, &self.storms_flying, &self.warning_map_flying,
            &self.air_flying, &self.uv_flying, &self.sun_flying,
            &self.pressure_flying, &self.pollen_flying, &self.biowetter_flying,
            &self.fire_danger_flying, &self.flood_flying, &self.avalanche_flying,
            &self.aurora_flying, &self.climate_flying, &self.report_flying,
        ] {
            f.set(None);
        }
    }

    /// Start a fetch unless the current generation is already in flight.
    /// A superseded in-flight request (generation moved on) does not block.
    pub(super) fn begin(&self, counter: &Cell<u64>, flying: &Cell<Option<u64>>) -> Option<u64> {
        if flying.get() == Some(counter.get()) && counter.get() != 0 {
            return None;
        }
        let next = counter.get() + 1;
        counter.set(next);
        flying.set(Some(next));
        Some(next)
    }

    pub(super) fn finish(&self, flying: &Cell<Option<u64>>, generation: u64) {
        if flying.get() == Some(generation) {
            flying.set(None);
        }
    }

    /// Always start a new generation, superseding any in-flight request.
    /// Used when a dependent source must refetch even if its previous
    /// request (for the old region) is still running.
    pub(super) fn begin_supersede(&self, counter: &Cell<u64>, flying: &Cell<Option<u64>>) -> Option<u64> {
        let next = counter.get() + 1;
        counter.set(next);
        flying.set(Some(next));
        Some(next)
    }
}

/// Cloneable handle shared by window callbacks and async tasks. Holds widgets,
/// the state cell and fetch/location generations; because signal handlers keep
/// clones alive, `connect_destroy` disconnects handlers and invalidates
/// generations to break reference cycles when a window closes.
#[derive(Clone)]
pub(super) struct Ctx {
    pub(super) state: Rc<RefCell<State>>,
    pub(super) settings: Settings,
    pub(super) current: CurrentSection,
    pub(super) hourly: HourlySection,
    pub(super) daily: DailySection,
    pub(super) alerts: AlertsSection,
    pub(super) civil_banner: gtk::Box,
    pub(super) civil_banner_label: gtk::Label,
    pub(super) map: MapSection,
    pub(super) footer: gtk::Label,
    pub(super) win: glib::WeakRef<adw::ApplicationWindow>,
    pub(super) city_label: gtk::Label,
    pub(super) rain_btn: gtk::Button,
    pub(super) history_btn: gtk::Button,
    pub(super) toast: adw::ToastOverlay,
    pub(super) scrolled: gtk::ScrolledWindow,
    pub(super) debounce: Rc<Cell<u64>>,
    pub(super) loc_gen: Rc<Cell<u64>>,
    pub(super) fetch_gen: Rc<FetchGen>,
    pub(super) render_pending: Rc<Cell<bool>>,
    pub(super) settings_dialog: Rc<RefCell<Option<adw::PreferencesDialog>>>,
}

pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    super::install_tints();
    let settings = Settings::new();
    let units = crate::units::from_settings(&settings);
    let tz = {
        let id = glib::TimeZone::local().identifier().to_string();
        if id.is_empty() { "Etc/UTC".to_string() } else { id }
    };

    let win = adw::ApplicationWindow::new(app);
    win.set_title(Some(&tr("Regenschirm")));
    win.set_default_size(960, 800);
    win.set_size_request(360, 320);
    // Closing hides the window only when notifications and background permission
    // are both active; the Quit action still ends the app.
    win.set_hide_on_close(settings.notifications_enabled() && settings.boolean("background-granted"));

    let header = adw::HeaderBar::new();
    let city_label = gtk::Label::new(Some(&tr("My location")));
    city_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    city_label.set_max_width_chars(32);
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

    let columns = gtk::Box::new(gtk::Orientation::Vertical, 24);
    columns.append(&left);
    columns.append(&right);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    // High-contrast civil banner: high-contrast themes suppress the red window
    // tint, so the banner carries the civil warning instead.
    let civil_banner = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    civil_banner.add_css_class("civil-hc-banner");
    let civil_banner_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    civil_banner_icon.set_pixel_size(18);
    civil_banner_icon.set_valign(gtk::Align::Center);
    let civil_banner_label = gtk::Label::new(None);
    civil_banner_label.set_wrap(true);
    civil_banner_label.set_xalign(0.0);
    civil_banner_label.set_hexpand(true);
    civil_banner.append(&civil_banner_icon);
    civil_banner.append(&civil_banner_label);
    civil_banner.set_visible(false);
    content.append(&civil_banner);
    content.append(&current.section.root);
    // Warnings sit directly under the hero and disappear when there are none.
    content.append(&alerts.section.root);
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
    // One consolidated source list at the very bottom, rebuilt from the
    // resolved provider and the data actually loaded for this place.
    let footer = gtk::Label::new(None);
    footer.set_visible(false);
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

    // Compact layout below 500sp: stack the hero columns, shrink the map and
    // truncate the location label earlier.
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 500sp").unwrap());
    bp.add_setter(map.map_widget(), "height-request", Some(&glib::Value::from(300)));
    bp.add_setter(&header, "show-title", Some(&glib::Value::from(false)));
    bp.add_setter(&city_label, "max-width-chars", Some(&glib::Value::from(18)));
    bp.add_setter(&current.hero_columns, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
    win.add_breakpoint(bp);

    // Wide layout from 1100sp: two equal columns with a wider clamp and up to
    // four tiles per row; below this everything stays single-column.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::parse("min-width: 1100sp").unwrap());
    wide.add_setter(&columns, "orientation", Some(&gtk::Orientation::Horizontal.to_value()));
    wide.add_setter(&columns, "homogeneous", Some(&glib::Value::from(true)));
    wide.add_setter(&columns, "spacing", Some(&glib::Value::from(32)));
    wide.add_setter(&clamp, "maximum-size", Some(&glib::Value::from(1440)));
    wide.add_setter(&clamp, "tightening-threshold", Some(&glib::Value::from(1200)));
    wide.add_setter(&current.tiles, "max-children-per-line", Some(&glib::Value::from(4u32)));
    win.add_breakpoint(wide);

    apply_color_scheme(&settings);
    // Keep the basemap style in sync with the effective dark/light scheme; the
    // map rebuilds its renderer when the flag changes.
    let style_map_id = {
        let map = map.clone();
        let mgr = adw::StyleManager::default();
        map.set_dark(mgr.is_dark());
        mgr.connect_dark_notify(move |mgr| map.set_dark(mgr.is_dark()))
    };

    let ctx = Ctx {
        state: Rc::new(RefCell::new(State {
            lat: 0.0, lon: 0.0, place: tr("My location"),
            place_state: None, place_country: None, place_resolved: false, used_nominatim: false,
            have_location: false,
            automatic: false, ip_location: false, t_location: None,
            units, tz, current: None, weather: None, alerts: None,
            air: None, uv: None, sun: None, pressure: None, pollen: None,
            biowetter: None, fire_danger: None, flood: None,
            avalanche: None, aurora: None, climate: None,
            report: None, report_state: None,
            rain_nowcast: None, rain_samples: None, storm_nowcast: None,
            t_current: None, t_weather: None, t_alerts: None,
            t_alerts_ok: None, alerts_failed: false, t_radar: None,
            t_radar_ok: None, t_storms: None, t_storms_ok: None,
            t_warning_map: None, t_warning_map_ok: None,
            t_air: None, t_uv: None, t_sun: None, t_pressure: None,
            t_pollen: None, t_biowetter: None, t_fire_danger: None,
            t_flood: None, t_avalanche: None, t_aurora: None, t_aurora_ok: None, t_climate: None,
            t_report: None, t_report_ok: None,
            air_error_shown: false, sun_error_shown: false, offline_toast_shown: false,
        })),
        settings: settings.clone(),
        current, hourly, daily, alerts, civil_banner, civil_banner_label, map,
        footer: footer.clone(),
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

    let rain_id = {
        let c = ctx.clone();
        rain_btn.connect_clicked(move |_| c.show_precipitation())
    };
    let history_id = {
        let c = ctx.clone();
        history_btn.connect_clicked(move |_| c.open_history())
    };
    let briefing_id = {
        let c = ctx.clone();
        ctx.current.connect_briefing_clicked(move |target| {
            use regenschirm_core::viewmodel::BriefingTarget;
            match target {
                BriefingTarget::Alerts => c.show_alerts(),
                BriefingTarget::Radar => c.show_radar(),
                BriefingTarget::Precipitation => c.show_precipitation(),
                BriefingTarget::Metric(kind) => c.current.show_metric(kind),
                BriefingTarget::Report => c.show_report(),
            }
        })
    };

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
    let style_hc_id = {
        let c = ctx.clone();
        adw::StyleManager::default().connect_high_contrast_notify(move |_| c.apply_weather_bg())
    };

    {
        let c = ctx.clone();
        let on_auto = { let c = c.clone(); move || c.use_my_location() };
        let on_city = { let c = c.clone(); move || c.schedule_resolve() };
        let settings_compare = settings.clone();
        let c_compare = c.clone();
        let on_compare = move || {
            let (units, tz) = {
                let s = c_compare.state.borrow();
                (s.units, s.tz.clone())
            };
            if let Some(win) = c_compare.win.upgrade() {
                crate::ui::compare::show(&win, settings_compare.clone(), units, tz);
            }
        };
        city_btn.set_popover(Some(&location_popover(&settings, c.state.clone(), on_auto, on_city, on_compare)));
    }

    {
        let c = ctx.clone();
        settings_btn.connect_clicked(move |_| c.open_settings(false));
    }
    {
        let c = ctx.clone();
        refresh_btn.connect_clicked(move |_| c.refresh_all());
    }
    // Central GSettings listener: apply changes incrementally instead of
    // reopening the window, and supersede in-flight fetches when a key changes
    // what those requests would have returned.
    let settings_changed_id = {
        let c = ctx.clone();
        settings.raw().connect_changed(None, move |_, key| {
            if key.starts_with("unit-") {
                let units = crate::units::from_settings(&c.settings);
                c.state.borrow_mut().units = units;
                c.map.set_units(units);
                c.map.refresh_units();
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
            } else if key == "confidence-band" {
                // Supersede an in-flight forecast fetch so its answer for the
                // old setting is discarded and the new setting applies at once.
                c.fetch_weather_supersede();
                c.render_current();
            } else if key == "hidden-tiles" || key == "pinned-tiles" {
                c.render_current();
            } else if matches!(
                key,
                "notify-warnings" | "notify-rain" | "notify-storms" | "notify-pollen"
                    | "notify-aurora" | "background-granted"
            ) {
                if let Some(win) = c.win.upgrade() {
                    win.set_hide_on_close(
                        c.settings.notifications_enabled() && c.settings.boolean("background-granted"),
                    );
                }
            } else if key == "language" {
                c.sync_widget_config(None);
            } else if key == "location-mode" || key.starts_with("city-") {
                c.sync_widget_config(None);
                // A place chosen elsewhere (e.g. a GNOME search result) must
                // load in this window too.
                if c.settings.string("location-mode") == "city" {
                    c.schedule_resolve();
                }
            } else if key == "show-state" || key == "show-country" {
                let (place, hint, country, automatic, have_location, lat, lon) = {
                    let s = c.state.borrow();
                    (
                        s.place.clone(),
                        s.place_state.clone().or_else(|| s.report_state.clone()),
                        s.place_country.clone(),
                        s.automatic,
                        s.have_location,
                        s.lat,
                        s.lon,
                    )
                };
                c.set_place(&place, hint.as_deref(), country.as_deref());
                let widget_raw = { widget_place(&c.state.borrow()) };
                c.sync_widget_config(
                    (automatic && have_location).then_some((lat, lon, widget_raw.as_str())),
                );
            }
        })
    };

    // Periodic TTL check; the window focus handler below also triggers one when
    // the user returns to the app.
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
        let current = ctx.current.clone();
        let sections = [
            ctx.current.section.clone(),
            ctx.hourly.section.clone(),
            ctx.daily.section.clone(),
            ctx.alerts.section.clone(),
            ctx.map.section.clone(),
        ];
        let focus_id = RefCell::new(Some(focus_id));
        let rain_id = RefCell::new(Some(rain_id));
        let history_id = RefCell::new(Some(history_id));
        let briefing_id = RefCell::new(Some(briefing_id));
        let settings_changed_id = RefCell::new(Some(settings_changed_id));
        let style_map_id = RefCell::new(Some(style_map_id));
        let style_render_id = RefCell::new(Some(style_render_id));
        let style_hc_id = RefCell::new(Some(style_hc_id));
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
            if let Some(id) = style_hc_id.borrow_mut().take() {
                style_manager.disconnect(id);
            }
            if let Some(id) = refresh_timer.borrow_mut().take() {
                id.remove();
            }
            fetch_gen.invalidate();
            loc_gen.set(loc_gen.get() + 1);
            map.dispose();
            // Break the remaining button -> Ctx / section -> retry cycles so a
            // destroyed window in the background process can actually free.
            if let Some(id) = rain_id.borrow_mut().take() {
                rain_btn.disconnect(id);
            }
            if let Some(id) = history_id.borrow_mut().take() {
                history_btn.disconnect(id);
            }
            if let Some(id) = briefing_id.borrow_mut().take() {
                current.disconnect_briefing(id);
            }
            for section in &sections {
                section.clear_retry();
            }
            city_btn.set_popover(None::<&gtk::Popover>);
        });
    }

    win
}

impl Ctx {
    pub(super) fn open_settings(&self, tiles_first: bool) {
        if self.settings_dialog.borrow().is_some() {
            return;
        }
        let Some(win) = self.win.upgrade() else { return; };
        let c = self.clone();
        let c_horizon = self.clone();
        let horizon_short = {
            let s = self.state.borrow();
            s.have_location
                && regenschirm_core::provider::capabilities_for(s.lat, s.lon).horizon_extend
        };
        let dialog = settings_window::build(
            &self.settings,
            &win,
            tiles_first,
            horizon_short,
            move || c.schedule_resolve(),
            move || {
                // Supersede an in-flight forecast fetch so its answer for the
                // old setting is discarded and the new setting applies at once.
                c_horizon.fetch_weather_supersede();
            },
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

    /// Opens the historical weather dialog for the current place.
    fn open_history(&self) {
        let Some(win) = self.win.upgrade() else { return; };
        if win.visible_dialog().is_some() {
            return;
        }
        let (have_location, lat, lon, tz, place, hint, country, units) = {
            let s = self.state.borrow();
            (
                s.have_location,
                s.lat,
                s.lon,
                s.tz.clone(),
                s.place.clone(),
                s.place_state.clone().or_else(|| s.report_state.clone()),
                s.place_country.clone(),
                s.units,
            )
        };
        if !have_location {
            return;
        }
        let place = self.display_place(&place, hint.as_deref(), country.as_deref());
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

    /// Scrolls the dashboard to the warnings.
    fn show_alerts(&self) {
        let adjustment = self.scrolled.vadjustment();
        if let Some(point) = self.alerts.section.root.compute_point(
            &self.scrolled,
            &gtk::graphene::Point::new(0.0, 0.0),
        ) {
            adjustment.set_value(adjustment.value() + point.y() as f64);
        }
    }

    /// Scrolls the dashboard to the radar and starts playback.
    fn show_radar(&self) {
        self.scroll_to_section(&self.map.section.root);
        self.map.play();
    }

    /// Scrolls to "Next 48 hours" and opens its Precipitation tab.
    /// Without a forecast the hourly card is in its error state, so the
    /// working radar is the rain view instead.
    fn show_precipitation(&self) {
        if self.state.borrow().weather.is_none() {
            self.show_radar();
            return;
        }
        self.scroll_to_section(&self.hourly.section.root);
        self.hourly.show_precipitation();
    }

    fn scroll_to_section(&self, root: &gtk::Box) {
        let adjustment = self.scrolled.vadjustment();
        if let Some(point) = root.compute_point(
            &self.scrolled,
            &gtk::graphene::Point::new(0.0, 0.0),
        ) {
            // point.y() is relative to the viewport, so add the current offset.
            adjustment.set_value(adjustment.value() + point.y() as f64);
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use regenschirm_core::ttl::place_from_alerts;

    #[test]
    fn a_picked_city_keeps_its_name() {
        let alerts: api::AlertsResponse =
            serde_json::from_str(include_str!("../../tests/fixtures/alerts.json")).unwrap();
        assert_eq!(place_from_alerts(true, &alerts).as_deref(), Some("Berl. - Mitte"));
        assert_eq!(place_from_alerts(false, &alerts), None);
    }

    #[test]
    fn fetch_gen_coalesces_supersedes_and_invalidates() {
        let fetch_gen = FetchGen::default();
        let (counter, flying) = (&fetch_gen.current, &fetch_gen.current_flying);

        // First begin starts generation 1; a second begin while it flies is dropped.
        assert_eq!(fetch_gen.begin(counter, flying), Some(1));
        assert_eq!(fetch_gen.begin(counter, flying), None);
        fetch_gen.finish(flying, 1);
        assert_eq!(flying.get(), None);

        // A supersede always starts a newer generation, even mid-flight.
        assert_eq!(fetch_gen.begin(counter, flying), Some(2));
        assert_eq!(fetch_gen.begin_supersede(counter, flying), Some(3));
        // The superseded request's late finish must not clear the new flight.
        fetch_gen.finish(flying, 2);
        assert_eq!(flying.get(), Some(3));

        // invalidate bumps every generation and clears the flight.
        fetch_gen.invalidate();
        assert_eq!(counter.get(), 4);
        assert_eq!(flying.get(), None);
        // A late finish for the invalidated request is ignored too.
        fetch_gen.finish(flying, 3);
        assert_eq!(flying.get(), None);
    }
}
