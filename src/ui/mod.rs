//! Shared UI plumbing for the Linux GTK frontend: global CSS (tile tints,
//! weather backdrop, alert cards), reusable widget builders, icon mapping and
//! the one-time style installation every dashboard section depends on.
//!
//! The stylesheet is installed once per process against the default display;
//! section modules only add and remove the class names defined here.
pub mod about;
pub mod alerts;
pub mod current;
pub mod compare;
pub mod daily;
pub mod details;
pub mod gauges;
pub mod history;
pub mod hourly;
pub mod location_picker;
pub mod map;
mod map_draw;
mod map_tiles;
pub mod report;
pub mod section;
pub mod settings_window;
pub mod tint;
pub mod window;
mod window_fetch;
mod window_location;
mod window_render;

pub use regenschirm_core::daily::PrecipKind;
use gtk::prelude::*;
use std::cell::RefCell;
use std::sync::Once;

// App-wide stylesheet installed once by `install_tints`. Color-mix keeps the
// tints readable against libadwaita's card and window backgrounds.
const TINTS: &str = "
.tint-green   { background-color: color-mix(in srgb, #22c55e 16%, @card_bg_color); }
.tint-yellow  { background-color: color-mix(in srgb, #fbbf24 20%, @card_bg_color); }
.tint-orange  { background-color: color-mix(in srgb, #f97316 22%, @card_bg_color); }
.tint-red     { background-color: color-mix(in srgb, #ef4444 24%, @card_bg_color); }
.tint-violet  { background-color: color-mix(in srgb, #8b5cf6 24%, @card_bg_color); }
.tint-blue-1  { background-color: color-mix(in srgb, #38bdf8 14%, @card_bg_color); }
.tint-blue-2  { background-color: color-mix(in srgb, #38bdf8 18%, @card_bg_color); }
.tint-blue-3  { background-color: color-mix(in srgb, #38bdf8 24%, @card_bg_color); }
.tint-gold-1  { background-color: color-mix(in srgb, #fbbf24 15%, @card_bg_color); }
.tint-gold-2  { background-color: color-mix(in srgb, #fbbf24 20%, @card_bg_color); }
.tint-gold-3  { background-color: color-mix(in srgb, #fbbf24 25%, @card_bg_color); }
.tint-green .tile-icon { color: #22c55e; }
.tint-yellow .tile-icon { color: #fbbf24; }
.tint-orange .tile-icon { color: #f97316; }
.tint-red .tile-icon { color: #ef4444; }
.tint-violet .tile-icon { color: #8b5cf6; }
.tint-blue-1 .tile-icon, .tint-blue-2 .tile-icon, .tint-blue-3 .tile-icon { color: #38bdf8; }
.tint-gold-1 .tile-icon, .tint-gold-2 .tile-icon, .tint-gold-3 .tile-icon { color: #fbbf24; }
.metric-tile  { padding: 0; border: none; box-shadow: none; background-image: none;
                transition: box-shadow 150ms ease; }
.metric-tile:hover { box-shadow: inset 0 0 0 1px alpha(currentColor, 0.22); }
.metric-tile:active { box-shadow: inset 0 0 0 2px alpha(currentColor, 0.3); }
.metric-tile:focus-visible { box-shadow: inset 0 0 0 2px @accent_bg_color; }
.metric-swatch { min-width: 14px; min-height: 14px; border-radius: 4px; }
.metric-swatch-neutral { border: 1px solid rgba(128, 128, 128, 0.45); }
.pinned-chip { padding: 5px 12px; }
.hero-open { padding: 10px 4px 6px; background: none; border: none; box-shadow: none; }
.hero-temp { font-size: 52px; font-weight: 300; letter-spacing: -0.02em; }
.civil-hc-banner { background-color: #c01c28; color: #ffffff; border-radius: 12px; padding: 10px 14px; }
.briefing-pill { padding: 7px 14px; border-radius: 999px; background-color: alpha(@window_fg_color, 0.08); }
.briefing-pill:hover { background-color: alpha(@window_fg_color, 0.13); }
.briefing-civil { background-color: color-mix(in srgb, #e01b24 22%, @window_bg_color); }
.alert-badge { padding: 1px 8px; border-radius: 999px; background-color: alpha(@window_fg_color, 0.1); font-size: 0.8em; font-weight: 600; }
.alert-badge-civil { background-color: alpha(#e01b24, 0.3); color: @window_fg_color; }
.alert-badge-minor { background-color: alpha(#3584e4, 0.3); }
.alert-badge-moderate { background-color: alpha(#f6d32d, 0.35); }
.alert-badge-severe { background-color: alpha(#ff7800, 0.35); }
.alert-badge-extreme { background-color: alpha(#e01b24, 0.35); }
.alert-card-minor    { background-color: color-mix(in srgb, #3584e4 20%, @card_bg_color); }
.alert-card-moderate { background-color: color-mix(in srgb, #f6d32d 20%, @card_bg_color); }
.alert-card-severe   { background-color: color-mix(in srgb, #ff7800 22%, @card_bg_color); }
.alert-card-extreme  { background-color: color-mix(in srgb, #e01b24 24%, @card_bg_color); }
.alert-card-civil    { background-color: color-mix(in srgb, #e01b24 24%, @card_bg_color);
                       box-shadow: inset 0 0 0 1.5px alpha(#e01b24, 0.55); }
.hourly-tabs { background-color: alpha(@window_fg_color, 0.06); border-radius: 999px; padding: 2px; }
.hourly-tabs togglebutton { border-radius: 999px; padding: 3px 10px; min-height: 0; }
.hourly-tabs togglebutton:checked { background-color: alpha(@window_fg_color, 0.14); font-weight: 600; }
.hourly-tabs togglebutton.rain-cue:not(:checked) { background-color: alpha(@accent_bg_color, 0.16); }
.map-layer-row { border-radius: 8px; padding: 6px 10px; min-height: 0; }
.map-layer-row:checked { background-color: alpha(@window_fg_color, 0.12); }
.map-playbar { padding: 6px 10px; }
.map-playbar scale { padding: 6px 4px; }
.map-playbar scale > trough { min-height: 4px; border-radius: 999px;
                              background-color: alpha(@window_fg_color, 0.16); }
.map-playbar scale > trough > highlight { border-radius: 999px;
                                          background-color: @accent_bg_color; }
.map-playbar scale > trough > slider { background-color: @accent_bg_color;
                                       background-image: none; border-radius: 999px;
                                       min-width: 14px; min-height: 14px; margin: -5px;
                                       box-shadow: 0 0 0 2px @card_bg_color; }
button.map-time { background-color: alpha(@window_fg_color, 0.07); background-image: none;
                  border: none; box-shadow: none; border-radius: 999px;
                  padding: 3px 10px; min-width: 108px; min-height: 0; }
button.map-time:hover { background-color: alpha(@window_fg_color, 0.13); }
button.map-time:active { background-color: alpha(@window_fg_color, 0.18); }
button.map-time:disabled { background-color: alpha(@window_fg_color, 0.05); }
.daily-today { font-weight: 600; }
.cloud-scale { min-width: 14px; min-height: 14px; border-radius: 4px;
               background-image: linear-gradient(to right, rgb(242, 242, 242), rgb(85, 85, 85)); }
window.weather-clear-day   { background-color: color-mix(in srgb, #38bdf8 11%, @window_bg_color); }
window.weather-clear-night { background-color: color-mix(in srgb, #1d4ed8 13%, @window_bg_color); }
window.weather-cloudy      { background-color: color-mix(in srgb, #64748b 10%, @window_bg_color); }
window.weather-fog         { background-color: color-mix(in srgb, #94a3b8 11%, @window_bg_color); }
window.weather-rain        { background-color: color-mix(in srgb, #0284c7 12%, @window_bg_color); }
window.weather-snow        { background-color: color-mix(in srgb, #7dd3fc 13%, @window_bg_color); }
window.weather-storm       { background-color: color-mix(in srgb, #6366f1 14%, @window_bg_color); }
window.weather-civil-alert { background-color: color-mix(in srgb, #e01b24 26%, @window_bg_color); }
window.weather-bg headerbar { background-color: transparent; box-shadow: none; }
@media (prefers-contrast: more) {
  window.weather-bg { background-color: @window_bg_color; }
  .alert-badge-civil { background-color: #e01b24; color: #ffffff; }
  .alert-card { background-color: @card_bg_color; }
  .alert-card.alert-card-minor { box-shadow: inset 0 0 0 2px #3584e4; }
  .alert-card.alert-card-moderate { box-shadow: inset 0 0 0 2px #f6d32d; }
  .alert-card.alert-card-severe { box-shadow: inset 0 0 0 2px #ff7800; }
  .alert-card.alert-card-extreme, .alert-card.alert-card-civil { box-shadow: inset 0 0 0 2px #e01b24; }
  .metric-tile { background-color: @card_bg_color; }
  .metric-tile.tint-green { box-shadow: inset 0 0 0 2px #22c55e; }
  .metric-tile.tint-yellow { box-shadow: inset 0 0 0 2px #fbbf24; }
  .metric-tile.tint-orange { box-shadow: inset 0 0 0 2px #f97316; }
  .metric-tile.tint-red { box-shadow: inset 0 0 0 2px #ef4444; }
  .metric-tile.tint-violet { box-shadow: inset 0 0 0 2px #8b5cf6; }
  .metric-tile.tint-blue-1, .metric-tile.tint-blue-2, .metric-tile.tint-blue-3 { box-shadow: inset 0 0 0 2px #38bdf8; }
  .metric-tile.tint-gold-1, .metric-tile.tint-gold-2, .metric-tile.tint-gold-3 { box-shadow: inset 0 0 0 2px #fbbf24; }
}
";

thread_local! {
    static MOON_PROVIDER: gtk::CssProvider = {
        let provider = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        provider
    };
    static MOON_CSS: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Build the moon-phase gradient CSS; `illumination` is the visible disc
/// percentage and `waxing` chooses which side is lit.
fn moon_css(illumination: f64, waxing: bool, dark: bool) -> String {
    // Both halves keep enough contrast for the theme foreground.
    let (lit, shadow) = if dark { ("#6f6f6f", "#2f2f2f") } else { ("#e4e4e4", "#a8a8a8") };
    // Snap a nearly full moon to 100 %: a hairline of shadow looks like a glitch.
    let p = if illumination >= 99.5 {
        100.0
    } else {
        (illumination / 100.0).clamp(0.0, 1.0) * 100.0
    };
    let direction = if waxing { "to left" } else { "to right" };
    format!(
        ".metric-tile.moon-phase {{ background-image: linear-gradient({direction}, {lit} 0%, {lit} {p:.2}%, {shadow} {p:.2}%, {shadow} 100%); }}"
    )
}

/// The tile itself becomes the moon: a lit fraction on the waxing/waning side
/// and a shadow fraction on the other, with a crisp terminator.
pub fn set_moon_gradient(card: &gtk::Button, illumination: f64, waxing: bool, dark: bool) {
    card.add_css_class("moon-phase");
    let css = moon_css(illumination, waxing, dark);
    // Loading an unchanged stylesheet still restyles every widget on the display.
    MOON_CSS.with(|last| {
        if *last.borrow() != css {
            MOON_PROVIDER.with(|p| p.load_from_string(&css));
            *last.borrow_mut() = css;
        }
    });
}

/// Tile tint classes plus the 101 generated cloud-cover classes.
fn tints_css() -> String {
    let mut css = String::from(TINTS);
    for percent in 0..=100 {
        let hex = regenschirm_core::tone::cloud_tint_hex(percent as f64);
        css.push_str(&format!(
            ".cloud-cover-{percent} {{ background-color: color-mix(in srgb, {hex} 18%, @card_bg_color); }}\n"
        ));
    }
    css
}

/// Install the shared tile/alert CSS once per process for the default display.
pub fn install_tints() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&tints_css());
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

/// A clickable rounded card plus its padded content box, optionally tinted.
pub fn tile_shell(tint: Option<&str>) -> (gtk::Button, gtk::Box) {
    let card = gtk::Button::new();
    card.add_css_class("card");
    card.add_css_class("metric-tile");
    if let Some(tint) = tint {
        card.add_css_class(tint);
    }
    card.set_hexpand(true);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 2);
    inner.set_margin_top(8);
    inner.set_margin_bottom(8);
    inner.set_margin_start(10);
    inner.set_margin_end(10);
    inner.set_hexpand(true);
    card.set_child(Some(&inner));
    (card, inner)
}

/// Header row shared by metric and Bento cards: icon, caption.
pub fn tile_header(icon: &str, label: &str, tint: Option<&str>) -> gtk::Box {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(16);
    img.set_valign(gtk::Align::Center);
    if tint.is_some() {
        img.add_css_class("tile-icon");
    } else {
        img.add_css_class("dim-label");
    }
    let l = gtk::Label::new(Some(label));
    l.add_css_class("caption");
    l.add_css_class("dim-label");
    l.set_halign(gtk::Align::Start);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    head.append(&img);
    head.append(&l);
    head
}

/// Compact glance chip for a metric pinned to the current weather card.
pub fn pinned_chip(icon: &str, text: &str) -> gtk::Button {
    let chip = gtk::Button::new();
    chip.add_css_class("pill");
    chip.add_css_class("pinned-chip");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(16);
    img.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(text));
    label.add_css_class("caption");
    label.add_css_class("numeric");
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(18);
    row.append(&img);
    row.append(&label);
    chip.set_child(Some(&row));
    chip.set_tooltip_text(Some(text));
    chip.update_property(&[gtk::accessible::Property::Label(text)]);
    chip
}

/// Rounded rectangle path, clamped so small swatches stay valid.
pub fn rounded_rect(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let r = radius.min(w / 2.0).min(h / 2.0);
    cr.new_path();
    cr.move_to(x + r, y);
    cr.line_to(x + w - r, y);
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.line_to(x + w, y + h - r);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.line_to(x + r, y + h);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.line_to(x, y + r);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// Map a Bright Sky icon alias to our bundled flat colour weather SVG.
pub fn weather_icon(api: Option<&str>) -> &'static str {
    match api.unwrap_or("") {
        "clear-day" => "regenschirm-clear-day",
        "clear-night" => "regenschirm-clear-night",
        "partly-cloudy-day" => "regenschirm-partly-cloudy-day",
        "partly-cloudy-night" => "regenschirm-partly-cloudy-night",
        "fog" => "regenschirm-fog",
        "rain" => "regenschirm-rain",
        "sleet" => "regenschirm-sleet",
        "snow" => "regenschirm-snow",
        "hail" => "regenschirm-hail",
        "thunderstorm" => "regenschirm-thunderstorm",
        "wind" => "regenschirm-wind",
        _ => "regenschirm-cloudy",
    }
}

/// Root-window weather classes managed by `window_render::set_weather_bg`;
/// each refresh removes all of them before applying at most one.
pub const WEATHER_BG_CLASSES: [&str; 8] = [
    "weather-clear-day",
    "weather-clear-night",
    "weather-cloudy",
    "weather-fog",
    "weather-rain",
    "weather-snow",
    "weather-storm",
    "weather-civil-alert",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moon_gradient() {
        let waxing = moon_css(50.0, true, true);
        assert!(waxing.contains("to left"));
        assert!(waxing.contains("#6f6f6f 50.00%"));
        assert!(waxing.contains("#2f2f2f 50.00%"));

        let waning = moon_css(50.0, false, false);
        assert!(waning.contains("to right"));
        assert!(waning.contains("#e4e4e4 50.00%"));
        assert!(waning.contains("#a8a8a8 50.00%"));

        assert!(moon_css(-1.0, true, true).contains("#6f6f6f 0.00%"));
        assert!(moon_css(99.7, false, true).contains("#6f6f6f 100.00%"));
        assert!(moon_css(101.0, true, true).contains("#6f6f6f 100.00%"));
    }

    #[test]
    fn css_contains_all_cloud_classes() {
        let css = tints_css();
        assert!(css.contains(".cloud-cover-0 "));
        assert!(css.contains(".cloud-cover-50 "));
        assert!(css.contains(".cloud-cover-100 "));
        for cls in [
            ".alert-card-minor",
            ".alert-card-moderate",
            ".alert-card-severe",
            ".alert-card-extreme",
            ".alert-card-civil",
        ] {
            assert!(css.contains(cls), "missing {cls}");
        }
    }

    #[test]
    fn weather_bg_maps_conditions() {
        use regenschirm_core::tone::WeatherBackdrop;
        assert_eq!(WeatherBackdrop::from_icon(Some("clear-day")).css_class(), "weather-clear-day");
        assert_eq!(WeatherBackdrop::from_icon(Some("clear-night")).css_class(), "weather-clear-night");
        assert_eq!(WeatherBackdrop::from_icon(Some("rain")).css_class(), "weather-rain");
        assert_eq!(WeatherBackdrop::from_icon(Some("thunderstorm")).css_class(), "weather-storm");
        assert_eq!(WeatherBackdrop::from_icon(None).css_class(), "weather-cloudy");
    }
}

pub use regenschirm_core::viewmodel::{condition_text, weekday_short};
