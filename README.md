<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.bartkrauler.Regenschirm.svg" width="128" alt="Regenschirm icon">
</p>

# Regenschirm

A native GNOME (GTK4 / libadwaita) weather app for Germany written in Rust.

![Regenschirm showing current weather, hourly and daily forecasts, warnings, and rain radar](data/screenshot.png)

> This is a hobby project and was developed with AI assistance. Releases are distributed directly from this GitHub repository rather than through Flathub. Both facts are reasons why the project will not land on Flathub for now.

## Features

- **Current weather, 48-hour forecast & 10-day outlook** from Deutscher Wetterdienst (DWD) via [Bright Sky](https://brightsky.dev)
- **Interactive rain radar** (2 hours back, 2 hours ahead in 5-minute steps) with DWD thunderstorm cells & lightning areas, playback, dark-mode map tiles and a title-bar umbrella indicator
- **Official DWD weather warnings** sorted by severity
- **Rain nowcast in the "Now" section** (raining until, or rain in N minutes) and a clickable umbrella that jumps to the radar
- **DWD pollen index** with per-type today/tomorrow/day-after detail and colour-coded tile
- **Interactive forecast:** click an hour in the 48-hour chart for details, expand a day for morning/afternoon/evening and wind
- **Saved places** in the location popover, plus feels-like temperature and a local JSON cache for offline starts
- **Optional background notifications** for new DWD warnings and rain starting within the next hour (via the XDG Background Portal)
- **Optional GNOME Notification Center widget** replacing the built-in GNOME Weather widget with current weather, 24-hour range, wind/gusts, DWD warnings, 5-minute rain radar nowcast, 5-hour forecast with rain probability, sun times and elevated UV/AQI — toggleable in Settings and runs independently even when Regenschirm is closed
- **Tinted metric tiles with explanations:** wind, gusts, visibility, humidity, dew point, cloud cover, precipitation, sunshine, regional air-pressure high/low analysis, air quality & UV index, sunrise/sunset, day length and moon phase
- **Automatic or manual location** (XDG Location Portal, IP fallback, OpenStreetMap Nominatim search)
- **German & English UI**, switchable units (°C/°F/K, km/h–Bft, hPa/mmHg/inHg, mm/in, m/km) and light/dark/system theme

## Installation

### From the GitHub Flatpak repository (with automatic updates)

The repository is hosted on [GitHub Pages](https://bartkrauler.github.io/Regenschirm/). It uses the GNOME 51 runtime from Flathub, so add that runtime repository if you have not already:

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists --no-gpg-verify regenschirm https://bartkrauler.github.io/Regenschirm/repo/
flatpak install --user regenschirm io.github.bartkrauler.Regenschirm
```

Afterwards, `flatpak update` or GNOME Software installs new releases automatically.

### From a GitHub Release (Flatpak bundle)

Download the latest `Regenschirm-v<version>-x86_64.flatpak` file from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it:

```sh
flatpak install --user Regenschirm-v1.1.4-x86_64.flatpak
```

### Build from source (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08`:

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

## Data Sources

No API keys are required.

- Weather, warnings, radar & lightning: [Deutscher Wetterdienst (DWD)](https://www.dwd.de) via [Bright Sky](https://brightsky.dev) & [DWD GeoServer](https://maps.dwd.de)
- Pollen: [DWD Pollenflug](https://www.dwd.de/DE/leistungen/pollenflug/pollenflug.html)
- Air quality & regional pressure grid: [Open-Meteo](https://open-meteo.com) (CAMS & DWD ICON, CC BY 4.0)
- Sun & moon times: [sunrise-sunset.org](https://sunrise-sunset.org)
- Map tiles & city search: [OpenStreetMap](https://www.openstreetmap.org/copyright) & [Nominatim](https://nominatim.org)
- IP location fallback: [ipwho.is](https://ipwho.is)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).
