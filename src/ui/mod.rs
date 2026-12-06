pub mod about;
pub mod alerts;
pub mod current;
pub mod daily;
pub mod details;
pub mod gauges;
pub mod history;
pub mod hourly;
pub mod location_picker;
pub mod map;
pub mod report;
pub mod section;
pub mod settings_window;
pub mod tint;
pub mod window;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrecipKind {
    Rain,
    Sleet,
    Snow,
    Hail,
}

impl PrecipKind {
    pub fn from_record(condition: Option<&str>, icon: Option<&str>) -> Self {
        match condition.or(icon).unwrap_or("") {
            "hail" => Self::Hail,
            "snow" => Self::Snow,
            "sleet" => Self::Sleet,
            _ => Self::Rain,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Rain => crate::i18n::tr("Rain"),
            Self::Sleet => crate::i18n::tr("Sleet"),
            Self::Snow => crate::i18n::tr("Snow"),
            Self::Hail => crate::i18n::tr("Hail"),
        }
    }
}

use gtk::prelude::*;
use std::sync::Once;

const TINTS: &str = "
.tint-green   { background-color: rgba(143, 240, 164, 0.22); }
.tint-yellow  { background-color: rgba(249, 196, 64, 0.26); }
.tint-orange  { background-color: rgba(255, 163, 72, 0.22); }
.tint-red     { background-color: rgba(255, 123, 114, 0.22); }
.tint-violet  { background-color: rgba(220, 138, 221, 0.22); }
.tint-blue-1  { background-color: rgba(153, 193, 241, 0.12); }
.tint-blue-2  { background-color: rgba(153, 193, 241, 0.18); }
.tint-blue-3  { background-color: rgba(153, 193, 241, 0.24); }
.tint-gold-1  { background-color: rgba(248, 228, 92, 0.12); }
.tint-gold-2  { background-color: rgba(248, 228, 92, 0.18); }
.tint-gold-3  { background-color: rgba(248, 228, 92, 0.24); }
.metric-dot   { min-width: 8px; min-height: 8px; border-radius: 999px; }
.dot-green    { background-color: #2ec27e; }
.dot-yellow   { background-color: #e5a50a; }
.dot-orange   { background-color: #ff7800; }
.dot-red      { background-color: #e01b24; }
.dot-violet   { background-color: #9141ac; }
.dot-blue     { background-color: #3584e4; }
.dot-gold     { background-color: #f6d32d; }
.metric-tile  { padding: 0; border: none; box-shadow: none; background-image: none;
                transition: box-shadow 150ms ease; }
.metric-tile:hover { box-shadow: inset 0 0 0 1px alpha(currentColor, 0.22); }
.metric-tile:active { box-shadow: inset 0 0 0 2px alpha(currentColor, 0.3); }
.metric-tile:focus-visible { box-shadow: inset 0 0 0 2px @accent_bg_color; }
.metric-swatch { min-width: 14px; min-height: 14px; border-radius: 4px; }
.metric-swatch-neutral { border: 1px solid rgba(128, 128, 128, 0.45); }
.pinned-chip { padding: 5px 12px; }
.hero-card { padding: 14px 16px; }
.hero-temp { font-size: 52px; font-weight: 300; letter-spacing: -0.02em; }
.hero-report { padding: 4px 8px; border-radius: 8px; }
.hourly-tabs { background-color: alpha(@window_fg_color, 0.06); border-radius: 999px; padding: 2px; }
.hourly-tabs togglebutton { border-radius: 999px; padding: 3px 10px; min-height: 0; }
.hourly-tabs togglebutton:checked { background-color: alpha(@window_fg_color, 0.14); font-weight: 600; }
.map-layers { background-color: alpha(@window_bg_color, 0.94); border-radius: 999px;
              border: 1px solid alpha(@window_fg_color, 0.12); padding: 3px; }
.map-layers .map-layer-toggle { border-radius: 999px; padding: 4px 9px; }
.map-layers .map-layer-toggle:checked { background-color: alpha(@window_fg_color, 0.14); }
.map-layers .map-layer-toggle label { opacity: 0.72; }
.map-layers .map-layer-toggle image { opacity: 0.75; }
.map-layers .map-layer-toggle:checked label { opacity: 1; font-weight: 600; }
.map-layers .map-layer-toggle:checked image { opacity: 1; }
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
.map-time { background-color: alpha(@window_fg_color, 0.07); border-radius: 999px;
            padding: 3px 10px; min-width: 108px; }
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
window.weather-bg headerbar { background-color: transparent; box-shadow: none; }
@media (prefers-contrast: more) {
  window.weather-bg { background-color: @window_bg_color; }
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
}

fn moon_css(illumination: f64, waxing: bool, dark: bool) -> String {
    // Both halves keep enough contrast for the theme foreground.
    let (lit, shadow) = if dark { ("#6f6f6f", "#2f2f2f") } else { ("#e4e4e4", "#a8a8a8") };
    // A hairline of shadow on a nearly full moon only looks like a glitch.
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
    MOON_PROVIDER.with(|p| p.load_from_string(&moon_css(illumination, waxing, dark)));
}

/// The 101 cloud colours cover every whole percentage. The lightest grey still
/// uses black text, the darkest white; intermediate values take the combination
/// with the better WCAG contrast.
fn cloud_rgb(percent: f64) -> (u8, u8, u8) {
    let p = percent.clamp(0.0, 100.0) / 100.0;
    let channel = (242.0 + (85.0 - 242.0) * p).round() as u8;
    (channel, channel, channel)
}

fn relative_luminance(channel: u8) -> f64 {
    let c = channel as f64 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn cloud_foreground(percent: f64) -> &'static str {
    let (r, _, _) = cloud_rgb(percent);
    let luminance = relative_luminance(r);
    let black = (luminance + 0.05) / 0.05;
    let white = 1.05 / (luminance + 0.05);
    if black >= white { "#000000" } else { "#ffffff" }
}

fn tints_css() -> String {
    let mut css = String::from(TINTS);
    for percent in 0..=100 {
        let (r, g, b) = cloud_rgb(percent as f64);
        let fg = cloud_foreground(percent as f64);
        css.push_str(&format!(
            ".cloud-cover-{percent} {{ background-color: rgb({r}, {g}, {b}); }}\n\
             .cloud-cover-{percent} label, .cloud-cover-{percent} image {{ color: {fg}; }}\n\
             .cloud-cover-{percent} .dim-label {{ color: {fg}; opacity: 1; }}\n"
        ));
    }
    css
}

/// Install the tile tint classes once for this display.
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

/// Map a tint class name to a flat status dot class.
fn tint_dot_class(tint: &str) -> Option<&'static str> {
    match tint {
        "tint-green" => Some("dot-green"),
        "tint-yellow" => Some("dot-yellow"),
        "tint-orange" => Some("dot-orange"),
        "tint-red" => Some("dot-red"),
        "tint-violet" => Some("dot-violet"),
        "tint-blue-1" | "tint-blue-2" | "tint-blue-3" => Some("dot-blue"),
        "tint-gold-1" | "tint-gold-2" | "tint-gold-3" => Some("dot-gold"),
        _ => None,
    }
}

/// A clickable rounded card plus its padded content box.
pub fn tile_shell(tint: Option<&str>) -> (gtk::Button, gtk::Box) {
    let card = gtk::Button::new();
    card.add_css_class("card");
    card.add_css_class("metric-tile");
    card.set_hexpand(true);
    if let Some(tint) = tint {
        card.add_css_class(tint);
    }
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 2);
    inner.set_margin_top(8);
    inner.set_margin_bottom(8);
    inner.set_margin_start(10);
    inner.set_margin_end(10);
    inner.set_hexpand(true);
    card.set_child(Some(&inner));
    (card, inner)
}

/// Header row shared by metric and Bento cards: icon, caption, optional status dot.
pub fn tile_header(icon: &str, label: &str, tint: Option<&str>) -> gtk::Box {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(16);
    img.set_valign(gtk::Align::Center);
    img.add_css_class("dim-label");
    let l = gtk::Label::new(Some(label));
    l.add_css_class("caption");
    l.add_css_class("dim-label");
    l.set_halign(gtk::Align::Start);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    head.append(&img);
    head.append(&l);
    if let Some(tint) = tint {
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.set_valign(gtk::Align::Center);
        if let Some(cls) = tint_dot_class(tint) {
            dot.add_css_class("metric-dot");
            dot.add_css_class(cls);
        } else {
            dot.add_css_class("metric-dot");
            dot.add_css_class(tint);
        }
        head.append(&dot);
    }
    head
}

/// Rounded flat card with icon, dim label, prominent value, optional subtitle & status dot.
pub fn metric_tile(
    icon: &str,
    label: &str,
    value: &str,
    subtitle: Option<&str>,
    tint: Option<&str>,
    on_click: impl Fn() + 'static,
) -> gtk::Button {
    let (card, inner) = tile_shell(None);
    inner.append(&tile_header(icon, label, tint));
    let v = gtk::Label::new(Some(value));
    v.add_css_class("title-4");
    v.add_css_class("numeric");
    v.set_halign(gtk::Align::Start);
    v.set_xalign(0.0);
    v.set_wrap(true);
    v.set_max_width_chars(16);
    inner.append(&v);
    if let Some(sub) = subtitle {
        let s = gtk::Label::new(Some(sub));
        s.add_css_class("caption");
        s.add_css_class("dim-label");
        s.add_css_class("numeric");
        s.set_halign(gtk::Align::Start);
        s.set_ellipsize(gtk::pango::EllipsizeMode::End);
        inner.append(&s);
    }
    let accessible = format!("{}: {}. {}", label, value, crate::i18n::tr("Show details"));
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&crate::i18n::tr("Show details")));
    card.connect_clicked(move |_| on_click());
    card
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

pub const WEATHER_BG_CLASSES: [&str; 7] = [
    "weather-clear-day",
    "weather-clear-night",
    "weather-cloudy",
    "weather-fog",
    "weather-rain",
    "weather-snow",
    "weather-storm",
];

/// Map a Bright Sky icon alias to a flat atmospheric window-tint CSS class.
pub fn weather_bg_class(api: Option<&str>) -> &'static str {
    match api.unwrap_or("") {
        "clear-day" | "partly-cloudy-day" => "weather-clear-day",
        "clear-night" | "partly-cloudy-night" => "weather-clear-night",
        "fog" => "weather-fog",
        "rain" | "sleet" => "weather-rain",
        "snow" => "weather-snow",
        "thunderstorm" | "hail" => "weather-storm",
        _ => "weather-cloudy",
    }
}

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
    fn cloud_grays_are_clamped_and_readable() {
        assert_eq!(cloud_rgb(-10.0), (242, 242, 242));
        assert_eq!(cloud_rgb(0.0), (242, 242, 242));
        assert_eq!(cloud_rgb(50.0), (164, 164, 164));
        assert_eq!(cloud_rgb(100.0), (85, 85, 85));
        assert_eq!(cloud_rgb(120.0), (85, 85, 85));
        assert_eq!(cloud_foreground(0.0), "#000000");
        assert_eq!(cloud_foreground(100.0), "#ffffff");
    }

    #[test]
    fn css_contains_all_cloud_classes() {
        let css = tints_css();
        assert!(css.contains(".cloud-cover-0 "));
        assert!(css.contains(".cloud-cover-50 "));
        assert!(css.contains(".cloud-cover-100 "));
    }

    #[test]
    fn weather_bg_maps_conditions() {
        assert_eq!(weather_bg_class(Some("clear-day")), "weather-clear-day");
        assert_eq!(weather_bg_class(Some("clear-night")), "weather-clear-night");
        assert_eq!(weather_bg_class(Some("rain")), "weather-rain");
        assert_eq!(weather_bg_class(Some("thunderstorm")), "weather-storm");
        assert_eq!(weather_bg_class(None), "weather-cloudy");
    }
}

/// Translate a Bright Sky `condition` value.
pub fn condition_text(condition: Option<&str>) -> String {
    let key = match condition.unwrap_or("") {
        "dry" => "Dry",
        "fog" => "Fog",
        "rain" => "Rain",
        "sleet" => "Sleet",
        "snow" => "Snow",
        "hail" => "Hail",
        "thunderstorm" => "Thunderstorm",
        _ => "Unknown",
    };
    crate::i18n::tr(key)
}

/// Short translated weekday name.
pub fn weekday_short(w: chrono::Weekday) -> String {
    let key = match w {
        chrono::Weekday::Mon => "Mon",
        chrono::Weekday::Tue => "Tue",
        chrono::Weekday::Wed => "Wed",
        chrono::Weekday::Thu => "Thu",
        chrono::Weekday::Fri => "Fri",
        chrono::Weekday::Sat => "Sat",
        chrono::Weekday::Sun => "Sun",
    };
    crate::i18n::tr(key)
}
