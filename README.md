# Regenschirm

A native GNOME (GTK4 / libadwaita) weather app for Germany written in Rust.

## Features

- **Current weather, 48-hour forecast & 10-day outlook** from Deutscher Wetterdienst (DWD) via [Bright Sky](https://brightsky.dev)
- **Interactive rain radar** (2 hours back, 2 hours ahead in 5-minute steps) with playback, dark-mode map tiles and a title-bar umbrella indicator
- **Official DWD weather warnings** sorted by severity
- **Optional background notifications** for new DWD warnings and rain starting within the next hour (via the XDG Background Portal)
- **Tinted metric tiles with explanations:** wind, gusts, visibility, humidity, dew point, cloud cover, precipitation, sunshine, regional air-pressure high/low analysis, air quality & UV index, sunrise/sunset, day length and moon phase
- **Automatic or manual location** (XDG Location Portal, IP fallback, OpenStreetMap Nominatim search)
- **German & English UI**, switchable units (°C/°F/K, km/h–Bft, hPa/mmHg/inHg, mm/in, m/km) and light/dark/system theme

## Installation

### From a GitHub Release (Flatpak bundle)

Download `Regenschirm-0.9.0-x86_64.flatpak` from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it:

```sh
flatpak install --user Regenschirm-0.9.0-x86_64.flatpak
```

### Build from source (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//25.08` (or matching runtime SDK extension):

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

## Data Sources

No API keys are required.

- Weather, warnings & radar: [Deutscher Wetterdienst (DWD)](https://www.dwd.de) via [Bright Sky](https://brightsky.dev)
- Air quality & regional pressure grid: [Open-Meteo](https://open-meteo.com) (CAMS & DWD ICON, CC BY 4.0)
- Sun & moon times: [sunrise-sunset.org](https://sunrise-sunset.org)
- Map tiles & city search: [OpenStreetMap](https://www.openstreetmap.org/copyright) & [Nominatim](https://nominatim.org)
- IP location fallback: [ipwho.is](https://ipwho.is)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).
