<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.bartkrauler.Regenschirm.svg" width="128" alt="Regenschirm icon">
</p>

# Regenschirm

A native GNOME (GTK4 / libadwaita) weather app for Germany written in Rust.

![Regenschirm showing current weather, hourly and daily forecasts, warnings, and rain radar](data/screenshot.png)

> This is a hobby project and was developed with AI assistance. Releases are distributed directly from this GitHub repository rather than through Flathub. Both facts are reasons why the project will not land on Flathub for now.

## Features

- **Current weather, 48-hour forecast & 10-day outlook** from Deutscher Wetterdienst (DWD) via [Bright Sky](https://brightsky.dev), showing precipitation types (rain, sleet, snow, hail), nearest DWD observation station and solar irradiance
- **Interactive rain radar & DWD warning map** (2 hours back, 2 hours ahead in 5-minute steps) with toggleable DWD municipality warning polygons (tap for details), thunderstorm cells & lightning areas, playback, dark-mode map tiles and a title-bar umbrella indicator
- **Official DWD weather warnings & regional weather report** sorted by severity, plus collapsible DWD synoptic situation and 4-day text forecast (`VHDL01`)
- **Rain & thunderstorm nowcasts in the "Now" section** (raining/storm until, or starting in N minutes) and clickable indicators jumping to the radar
- **DWD pollen, bioweather, UV & forest fire danger:** personal allergy filter in the pollen popup, DWD UV forecast with peak time, and contextual bioweather & forest fire danger (WBI ≥ 3) tiles
- **Interactive forecast:** click an hour in the 48-hour chart for details, expand a day for morning/afternoon/evening and wind
- **Saved places with live weather preview** in the location popover, plus feels-like temperature and a local JSON cache for offline starts
- **Configurable background notifications** for DWD warnings (with minimum severity level), rain, nearby thunderstorms and high personal pollen load (via the XDG Background Portal)
- **Optional GNOME Notification Center widget** replacing the built-in GNOME Weather widget with current weather, 24-hour range, wind/gusts, DWD warnings, thunderstorm & rain radar nowcast, 5-hour forecast with rain probability, sun times and DWD UV / personal pollen / AQI badges — toggleable in Settings and runs independently even when Regenschirm is closed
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
flatpak install --user Regenschirm-v1.2.1-x86_64.flatpak
```

### Build from source (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08`:

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

## Data Sources

No API keys are required.

- Weather, warnings, radar, lightning & text reports: [Deutscher Wetterdienst (DWD)](https://www.dwd.de) via [Bright Sky](https://brightsky.dev), [DWD Open Data](https://opendata.dwd.de) & [DWD GeoServer](https://maps.dwd.de)
- Pollen, UV index, bioweather & forest fire danger: [Deutscher Wetterdienst (DWD)](https://opendata.dwd.de)
- Air quality & regional pressure grid: [Open-Meteo](https://open-meteo.com) (CAMS & DWD ICON, CC BY 4.0)
- Sun & moon times: [sunrise-sunset.org](https://sunrise-sunset.org)
- Map tiles & city search: [OpenStreetMap](https://www.openstreetmap.org/copyright) & [Nominatim](https://nominatim.org)
- IP location fallback: [ipwho.is](https://ipwho.is)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).
