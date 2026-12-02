pub mod about;
pub mod alerts;
pub mod current;
pub mod daily;
pub mod details;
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
.metric-tile  { padding: 0; border: none; box-shadow: none; background-image: none; }
.metric-tile:focus-visible { box-shadow: inset 0 0 0 2px @accent_bg_color; }
.metric-swatch { min-width: 14px; min-height: 14px; border-radius: 4px; }
.metric-swatch-neutral { border: 1px solid rgba(128, 128, 128, 0.45); }
.cloud-scale { min-width: 14px; min-height: 14px; border-radius: 4px;
               background-image: linear-gradient(to right, rgb(242, 242, 242), rgb(85, 85, 85)); }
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

/// A clickable rounded card plus its padded content box, optionally tinted.
/// The padding goes inside the card; margins outside it would make gutters
/// uneven and leave the text touching the rounded edge.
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

/// Rounded card with icon, dim label, a prominent value and a details popup.
pub fn metric_tile(
    icon: &str,
    label: &str,
    value: &str,
    tint: Option<&str>,
    on_click: impl Fn() + 'static,
) -> gtk::Button {
    let (card, inner) = tile_shell(tint);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(18);
    img.set_valign(gtk::Align::Center);
    let l = gtk::Label::new(Some(label));
    l.add_css_class("caption");
    l.add_css_class("dim-label");
    l.set_halign(gtk::Align::Start);
    l.set_wrap(true);
    head.append(&img);
    head.append(&l);
    inner.append(&head);
    let v = gtk::Label::new(Some(value));
    v.add_css_class("title-4");
    v.set_halign(gtk::Align::Start);
    v.set_wrap(true);
    inner.append(&v);
    let accessible = format!("{}: {}. {}", label, value, crate::i18n::tr("Show details"));
    card.update_property(&[gtk::accessible::Property::Label(&accessible)]);
    card.set_tooltip_text(Some(&crate::i18n::tr("Show details")));
    card.connect_clicked(move |_| on_click());
    card
}

/// Map a Bright Sky icon alias to an Adwaita symbolic icon name.
pub fn weather_icon(api: Option<&str>) -> &'static str {
    match api.unwrap_or("") {
        "clear-day" => "weather-clear-symbolic",
        "clear-night" => "weather-clear-night-symbolic",
        "partly-cloudy-day" => "weather-few-clouds-symbolic",
        "partly-cloudy-night" => "weather-few-clouds-night-symbolic",
        "fog" => "weather-fog-symbolic",
        "rain" => "weather-showers-symbolic",
        "sleet" => "weather-showers-scattered-symbolic",
        "snow" => "weather-snow-symbolic",
        "hail" => "weather-showers-symbolic",
        "thunderstorm" => "weather-storm-symbolic",
        "wind" => "weather-windy-symbolic",
        _ => "weather-overcast-symbolic",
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
