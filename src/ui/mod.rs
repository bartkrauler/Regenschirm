pub mod about;
pub mod alerts;
pub mod current;
pub mod daily;
pub mod hourly;
pub mod location_picker;
pub mod map;
pub mod section;
pub mod settings_window;
pub mod window;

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
