//! Rendering helpers and the display refresh path for the main window.
//!
//! Runs on the GTK main thread: reads `State` filled by window_fetch.rs and
//! pushes it into the section widgets, attribution footer and window weather
//! tint. `render_all` rebuilds everything after a location change or a setting
//! that affects units; `render_current` coalesces frequent tile-affecting
//! updates onto one idle callback.

use super::window::{Ctx, State};
use crate::api;
use crate::avalanche;
use crate::i18n::{tr, tr_fmt};
use crate::pollen::PollenKind;
use crate::radar::Nowcast;
use crate::settings::Settings;
use crate::units::Units;
use adw::prelude::*;

/// Apply the stored color-scheme preference to libadwaita's style manager.
pub(super) fn apply_color_scheme(settings: &Settings) {
    let mgr = adw::StyleManager::default();
    mgr.set_color_scheme(match settings.string("color-scheme").as_str() {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}
/// Apply (or clear) the weather-tinted root window classes. Civil alerts tint
/// even when the user disabled weather backgrounds; high-contrast themes skip
/// the tint because the dedicated banner carries the warning instead.
pub(super) fn set_weather_bg(win: &adw::ApplicationWindow, enabled: bool, icon: Option<&str>, civil: bool) {
    win.remove_css_class("weather-bg");
    for cls in super::WEATHER_BG_CLASSES {
        win.remove_css_class(cls);
    }
    // A civil warning always colours the window (safety first), unless the
    // user runs a high-contrast theme; the red banner in the UI then carries it.
    if (enabled || civil) && !adw::StyleManager::default().is_high_contrast() {
        if civil || icon.is_some() {
            win.add_css_class("weather-bg");
            win.add_css_class(regenschirm_core::tone::backdrop_for(icon, civil).css_class());
        }
    }
}
/// Context line comparing today's forecast mean with the 1991–2020 normal.
fn climate_line_for(s: &State) -> Option<String> {
    let normals = s.climate.as_ref()?;
    let weather = s.weather.as_ref()?;
    let today = chrono::Local::now().date_naive();
    let days = regenschirm_core::daily::days_for(weather);
    let day = days.iter().find(|d| d.date == today)?;
    let mean = day.tmin.zip(day.tmax).map(|(lo, hi)| (lo + hi) / 2.0)?;
    regenschirm_core::climate::comparison_line(normals, day.date, mean, &s.units)
}
fn place_today(s: &State) -> chrono::NaiveDate {
    if s.have_location {
        regenschirm_core::provider::local_date(s.lat, s.lon, chrono::Utc::now())
    } else {
        chrono::Local::now().date_naive()
    }
}
/// Today's forecast low/high in local time, used by the hero card.
fn today_range(weather: Option<&api::WeatherResponse>) -> Option<(f64, f64)> {
    let today = chrono::Local::now().date_naive();
    let day = super::daily::days_for(weather?)
        .into_iter()
        .find(|day| day.date == today)?;
    match (day.tmin, day.tmax) {
        (Some(low), Some(high)) => Some((low, high)),
        _ => None,
    }
}
/// One stderr line per failed background request. User-facing offline toasts
/// are rate-limited separately through the error/offline flags in `State`.
pub(super) fn log_fetch<T, E: std::fmt::Debug>(what: &str, result: &Result<Result<T, String>, E>) {
    match result {
        Ok(Err(error)) => eprintln!("regenschirm: {what}: {error}"),
        Err(error) => eprintln!("regenschirm: {what} task failed: {error:?}"),
        Ok(Ok(_)) => {}
    }
}

impl Ctx {
    pub(super) fn toast(&self, msg: &str) {
        self.toast.add_toast(adw::Toast::new(msg));
    }

    /// Open umbrella when rain is due within the radar window (two hours ahead),
    /// closed when dry, hidden when there is no radar data.
    pub(super) fn set_rain(&self, nc: Option<&Nowcast>, units: &Units) {
        let Some(nc) = nc else {
            self.rain_btn.set_visible(false);
            self.hourly.set_rain_active(false);
            return;
        };
        let tooltip = super::current::nowcast_text(Some(nc), units)
            .unwrap_or_else(|| tr("Dry for the next 2 hours"));
        self.rain_btn.set_tooltip_text(Some(&tooltip));
        self.rain_btn.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        let rain = matches!(nc, Nowcast::Raining { .. } | Nowcast::Starting { .. });
        self.hourly.set_rain_active(rain);
        if rain {
            self.rain_btn.add_css_class("accent");
            self.rain_btn.remove_css_class("dim-label");
        } else {
            self.rain_btn.remove_css_class("accent");
            self.rain_btn.add_css_class("dim-label");
        }
        self.rain_btn.set_visible(true);
    }

    /// Recompute the civil-alert banner and weather background from the current
    /// state and theme; called after fetches and on high-contrast changes.
    pub(super) fn apply_weather_bg(&self) {
        let (icon, civil, civil_headline) = {
            let s = self.state.borrow();
            let icon = s
                .current
                .as_ref()
                .and_then(|c| c.weather.icon.clone());
            let civil = s
                .alerts
                .as_ref()
                .is_some_and(|a| regenschirm_core::alerts::has_active_civil_alert(a, chrono::Utc::now()));
            let civil_headline = s.alerts.as_ref().and_then(|resp| {
                regenschirm_core::alerts::visible_alerts(resp, chrono::Utc::now())
                    .into_iter()
                    .find(|a| regenschirm_core::alerts::is_civil(a) && !a.is_cancel)
                    .map(|a| {
                        let de = regenschirm_core::i18n::lang().is_german();
                        let headline = a.headline(de);
                        if headline.is_empty() { a.event(de) } else { headline }
                    })
            });
            (icon, civil, civil_headline)
        };
        let high_contrast = adw::StyleManager::default().is_high_contrast();
        if civil && high_contrast {
            if let Some(headline) = &civil_headline {
                self.civil_banner_label.set_text(headline);
            }
        }
        self.civil_banner.set_visible(civil && high_contrast);
        if let Some(win) = self.win.upgrade() {
            set_weather_bg(
                &win,
                self.settings.boolean("weather-background"),
                icon.as_deref(),
                civil,
            );
        }
    }

    /// Rebuild the footer from the place's provider and the data actually on
    /// screen, so DWD/Open-Meteo/map credits never leak into other countries.
    pub(super) fn update_footer(&self) {
        let map_visible = self.map.section.root.is_visible();
        let s = self.state.borrow();
        let id = s.have_location
            .then(|| regenschirm_core::provider::resolve(s.lat, s.lon));
        let used = regenschirm_core::provider::UsedSources {
            air: s.air.is_some(),
            pressure: s.pressure.is_some(),
            sun: s.sun.is_some(),
            alerts: s.alerts.is_some(),
            civil_failed: s.alerts.as_ref().is_some_and(|a| a.civil_failed),
            // A manual city was found through Nominatim; SMHI's VMA filter
            // reverse-geocodes the county there as well.
            nominatim: !s.automatic
                || s.used_nominatim
                || (id == Some(regenschirm_core::provider::ProviderId::Smhi)
                    && s.alerts.is_some()),
            ip_location: s.ip_location,
            fallback: s.current.as_ref().is_some_and(|c| c.fallback)
                || s.weather.as_ref().is_some_and(|w| w.fallback),
            map: map_visible,
            horizon_extend: s.weather.as_ref().is_some_and(|w| w.days4_10_open_meteo),
            flood: s.flood.is_some(),
            avalanche_canada: s.avalanche.as_ref().is_some_and(|r| r.uses_avalanche_canada()),
            avalanche_nve: s.avalanche.as_ref().is_some_and(|r| r.uses_nve()),
            avalanche_kartverket: s.avalanche.as_ref().is_some_and(|r| r.uses_kartverket()),
            avalanche_alpine_source: s.avalanche.as_ref().and_then(|r| r.alpine_attribution()),
            flood_source: s.flood.as_ref().and_then(|_| {
                regenschirm_core::flood::attribution_for(s.lat, s.lon)
            }),
            alert_source: s.have_location
                .then(|| regenschirm_core::provider::alert_attribution_for(s.lat, s.lon))
                .flatten(),
            hourly_open_meteo: s.weather.as_ref().is_some_and(|w| w.hourly_open_meteo),
            aurora: s.aurora.as_ref().is_some_and(|r| r.relevant()),
            confidence: self.settings.boolean("confidence-band")
                && s.weather.as_ref().is_some_and(|w| w.confidence_open_meteo && !w.confidence.is_empty()),
            climate: climate_line_for(&s).is_some(),
            pollen: s.pollen.is_some(),
            pollen_open_meteo: s.pollen.as_ref().and_then(|p| p.source.as_deref()) == Some("open-meteo"),
        };
        let list = regenschirm_core::provider::active_attribution(id, used);
        drop(s);
        if list.is_empty() {
            self.footer.set_visible(false);
            return;
        }
        let links: Vec<String> = list
            .iter()
            .map(|(label, url)| {
                format!(
                    "<a href=\"{}\">{}</a>",
                    glib::markup_escape_text(url),
                    glib::markup_escape_text(label),
                )
            })
            .collect();
        self.footer.set_markup(&tr_fmt(
            "Sources: {links}",
            &[("links", &links.join(" · "))],
        ));
        self.footer.set_visible(true);
    }

    /// Refresh the hourly/precipitation chart after new radar point samples
    /// arrive without re-rendering the rest of the dashboard.
    pub(super) fn refresh_hourly(&self) {
        let s = self.state.borrow();
        let Some(w) = &s.weather else { return; };
        let confidence = if self.settings.boolean("confidence-band") {
            w.confidence.as_slice()
        } else {
            &[]
        };
        self.hourly.update(&w.weather, confidence, &s.units, s.rain_samples.as_deref());
    }

    /// Full render pass after location/cache changes or settings that alter
    /// units or tile composition. Borrows `State` synchronously; no awaits here.
    pub(super) fn render_all(&self) {
        let pollen_filter = PollenKind::from_keys(&self.settings.strv("pollen-filter"));
        let s = self.state.borrow();
        let units = s.units;
        let today = today_range(s.weather.as_ref());
        let place_today = place_today(&s);
        let climate_line = climate_line_for(&s);
        let avalanche = avalanche::effective_avalanche(
            s.avalanche.as_ref(),
            s.have_location.then_some(s.lat),
            s.have_location.then_some(s.lon),
            chrono::Utc::now(),
        );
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
                s.flood.as_ref(),
                s.aurora.as_ref(),
                avalanche.as_ref(),
                climate_line.as_deref(),
                today,
                place_today,
                &pollen_filter,
                s.alerts.as_ref(),
                s.rain_nowcast.as_ref(),
                s.storm_nowcast.as_ref(),
                s.report.as_ref().map(|r| r.headline.as_str()),
                &self.settings,
                &units,
            );
        }
        if let Some(w) = &s.weather {
            let confidence = if self.settings.boolean("confidence-band") {
                w.confidence.as_slice()
            } else {
                &[]
            };
            self.hourly.update(&w.weather, confidence, &units, s.rain_samples.as_deref());
            self.daily.update(&w, w.days4_10_open_meteo, &units);
        }
        let alerts_note = regenschirm_core::alerts::status_note(
            s.alerts.as_ref(), s.t_alerts_ok, s.alerts_failed, &units,
        );
        let advisories = if s.have_location {
            regenschirm_core::external_advisories::advisories_for(
                s.lat, s.lon, chrono::Utc::now(),
            )
        } else {
            Vec::new()
        };
        if let Some(a) = &s.alerts {
            self.alerts.update(
                a, alerts_note.as_deref(), &units, &advisories, &self.toast,
            );
        } else if !advisories.is_empty() && !s.alerts_failed {
            let empty = api::AlertsResponse {
                alerts: Vec::new(),
                location: None,
                civil_failed: false,
                civil_fetched_at: None,
            };
            self.alerts.update(
                &empty, None, &units, &advisories, &self.toast,
            );
        }
        self.set_place(
            &s.place,
            s.place_state.as_deref().or(s.report_state.as_deref()),
            s.place_country.as_deref(),
        );
        drop(s);
        self.update_footer();
        self.apply_weather_bg();
    }

    /// Rebuild the dashboard when data feeding the hero, briefing, tiles, footer
    /// or tint changes. Coalesced onto an idle callback: at startup a dozen fetch
    /// completions land in the same main-loop turn and must rebuild tiles once.
    pub(super) fn render_current(&self) {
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

    /// Actual redraw behind `render_current`: only the hero/tiles, footer and
    /// background depend on these updates, so hourly/daily/alerts are left alone.
    fn render_current_now(&self) {
        let pollen_filter = PollenKind::from_keys(&self.settings.strv("pollen-filter"));
        let s = self.state.borrow();
        let today = today_range(s.weather.as_ref());
        let place_today = place_today(&s);
        let climate_line = climate_line_for(&s);
        let avalanche = avalanche::effective_avalanche(
            s.avalanche.as_ref(),
            s.have_location.then_some(s.lat),
            s.have_location.then_some(s.lon),
            chrono::Utc::now(),
        );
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
                s.flood.as_ref(),
                s.aurora.as_ref(),
                avalanche.as_ref(),
                climate_line.as_deref(),
                today,
                place_today,
                &pollen_filter,
                s.alerts.as_ref(),
                s.rain_nowcast.as_ref(),
                s.storm_nowcast.as_ref(),
                s.report.as_ref().map(|r| r.headline.as_str()),
                &self.settings,
                &s.units,
            );
        }
        drop(s);
        self.update_footer();
        self.apply_weather_bg();
    }

}
