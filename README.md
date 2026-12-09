<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.bartkrauler.Regenschirm.svg" width="128" alt="Regenschirm icon">
</p>

# Regenschirm

A native GNOME (GTK4 / libadwaita) weather app for Germany written in Rust — with a flat, weather-aware design, DWD warnings and an interactive rain radar.

![Regenschirm showing the current weather, a flat 48-hour forecast, DWD weather situation, warnings and the rain radar](data/screenshot.png)

> This is a hobby project and was developed with AI assistance. Releases are distributed directly from this GitHub repository rather than through Flathub. Both facts are reasons why the project will not land on Flathub for now.

## What's new in 1.3

- **Flat, weather-aware design:** an optional subtle window tint follows the current weather, with custom flat weather icons, a calm Bento-style dashboard and full contrast in light, dark and high-contrast themes.
- **Dashboard your way:** hide metric tiles and pin up to four favourites directly to the current weather card. Settings are now split into **General**, **Tiles** and **Notifications**.
- **Consolidated metric cards:** wind with a compass and gusts, humidity with dew point and comfort range, pressure with a trend scale, UV with a level meter, air quality with a flat AQI scale, and a sun card with a live horizon arc.
- **48-hour Wind view:** switch between temperature/rain and wind inside the same chart, with hourly wind arrows, average wind and gust curves.
- **DWD weather situation in the Now card:** the current DWD headline sits in the hero card; one click opens the full synoptic situation, warning outlook and 4-day text forecast.
- **Refined radar:** floating layer pills, an integrated playbar above the map attribution, a current-centred timeline and a flat intensity legend.
- **Weather look-back:** a new calendar button shows DWD station observations for any calendar day over the last five years — or one specific year since 2010 — with sunshine hours, rain totals and expandable morning/afternoon/evening details.
- **Matching GNOME Shell widget:** the optional notification-centre widget now uses the same flat weather icons, cards and weather tint as the app.

## Features

- **Current weather, 48-hour forecast & 10-day outlook** from Deutscher Wetterdienst (DWD) via [Bright Sky](https://brightsky.dev), including precipitation types (rain, sleet, snow, hail), nearest DWD observation station and solar irradiance
- **Interactive rain radar & DWD warning map** (2 hours back, 2 hours ahead in 5-minute steps) with toggleable DWD municipality warning polygons (tap for details), thunderstorm cells & lightning areas, playback, dark map tiles and a title-bar umbrella indicator; radar area configurable in Settings (100 km, 150 km, 200 km or whole Germany — larger areas download more slowly)
- **Official DWD weather warnings & regional weather report** sorted by severity, plus the DWD synoptic situation and 4-day text forecast (`VHDL01`) in a dialog
- **Rain & thunderstorm nowcasts in the Now card** (raining/storm until, or starting in N minutes) with clickable indicators jumping to the radar
- **DWD pollen, bioweather, UV & forest fire danger:** personal allergy filter, DWD UV forecast with peak time, and contextual bioweather & forest fire danger (WBI ≥ 3) cards
- **Interactive forecast:** click an hour in the 48-hour chart for details, expand a day for morning/afternoon/evening and wind
- **Weather look-back:** five years of DWD station observations for any calendar day, or a single past year since 2010, with sunshine hours, rain totals and expandable daily details
- **Configurable tiles:** show/hide dashboard cards and pin up to four favourites in the current weather card
- **Saved places with live weather preview** in the location popover, plus feels-like temperature and a local JSON cache for offline starts
- **Configurable background notifications** for DWD warnings (with minimum severity level), rain, nearby thunderstorms and high personal pollen load (via the XDG Background Portal)
- **Optional GNOME Notification Center widget** replacing the built-in GNOME Weather widget with current weather, 24-hour range, wind/gusts, DWD warnings, thunderstorm & rain radar nowcast, 5-hour forecast, sun times and UV / personal pollen / AQI badges — toggleable in Settings and runs independently even when Regenschirm is closed
- **Automatic or manual location** (XDG Location Portal, IP fallback, OpenStreetMap Nominatim search)
- **German & English UI**, switchable units (°C/°F/K, km/h–Bft, hPa/mmHg/inHg, mm/in, m/km), weather background and light/dark/system theme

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

Download the latest `Regenschirm-v1.3.3-x86_64.flatpak` file from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it:

```sh
flatpak install --user Regenschirm-v1.3.3-x86_64.flatpak
```

### Build from source (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08`:

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

### GNOME Notification Center widget

Enable **Settings → Notifications → Replace GNOME Weather widget**. Regenschirm installs the bundled extension and asks GNOME Shell to enable it. On Wayland a one-time log out and back in is required after the first installation or an update.

## Usage notes

- **Settings** are grouped into **General**, **Tiles** and **Notifications**. Under **Tiles**, each dashboard card can be shown or hidden and pinned to the Now card; up to four pinned cards fit, and a fifth replaces the oldest.
- **Weather background** can be disabled under **Settings → General → Appearance** if you prefer a neutral window.
- **Radar:** toggle rain, thunderstorms and warning polygons directly on the map. The playbar steps through the 5-minute frames; dragging the slider pauses playback.
- **Keyboard:** `Ctrl+L` chooses a location, `Ctrl+,` opens Settings, `Ctrl+R` or `F5` refreshes, and `Space` starts or pauses the radar loop.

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
