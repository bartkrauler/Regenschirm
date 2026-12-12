<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.bartkrauler.Regenschirm.svg" width="128" alt="Regenschirm icon">
</p>

# Regenschirm

A native weather app for Germany — built on one shared Rust core and available for Linux (GNOME / GTK4 & libadwaita), Android (Jetpack Compose / Material 3) and Wear OS (standalone). No API keys are required, and the Android and Wear OS apps use no Google Play Services, Firebase or Google Maps.

![Regenschirm on Linux showing current weather with rain nowcast, DWD warning, 48-hour forecast, 10-day outlook and interactive OpenFreeMap rain radar with warning polygons](screenshots/linux.png)

> This is a hobby project and was developed with AI assistance. Releases are distributed directly from this GitHub repository rather than through Flathub. Both facts are reasons why the project will not land on Flathub for now.

## Features

- **Current weather, 48-hour chart & 10-day outlook** from Deutscher Wetterdienst (DWD) via [Bright Sky](https://brightsky.dev), including precipitation types (rain, sleet, snow, hail), feels-like temperature, nearest DWD observation station and global solar irradiance. The 48-hour chart switches between **Weather** (temperature and precipitation) and **Wind** (hourly wind arrows, average wind and gusts) with interactive hour details; 10-day rows expand into morning, afternoon and evening periods plus wind.
- **Interactive rain radar, thunderstorms & DWD warning map** on OpenFreeMap vector maps (light and dark styles, no API key): 5-minute radar frames two hours back and two hours ahead, toggleable rain, DWD thunderstorm cells and lightning areas, and tappable DWD municipality warning polygons. Includes a playbar, time slider, autoplay, intensity legend, configurable radar area (100 km, 150 km, 200 km or all of Germany) and rain/thunderstorm nowcasts in the Now card that jump straight to the radar.
- **Official DWD warnings, civil-protection warnings (NINA) & regional DWD report:** DWD weather warnings plus BBK / NINA alerts from [warnung.bund.de](https://warnung.bund.de) (MoWaS/NINA, KATWARN, BIWAPP, LHP, police) with source badge, affected area, validity, instructions, sender and all-clear detection. Active warnings sit directly below the Now card, highlighted with a red alert tint or a high-contrast banner. A briefing row opens the regional DWD weather and warning report (`VHDL01`) with synoptic situation and 4-day text forecast.
- **14 configurable metric tiles with gauges and details:**
  - *Weather:* wind with compass and gusts, humidity with dew point and comfort range, pressure with a 3-hour trend and regional high/low classification, visibility, cloud cover, precipitation (1 h) and sunshine (1 h).
  - *Sun and moon:* sun times with a live horizon arc, day length, sunrise and sunset; moon phase and illumination.
  - *Air quality:* European AQI with a five-band scale and individual pollutants (Open-Meteo / CAMS), and the DWD UV hazard index with daily peak time.
  - *Health and hazards:* DWD pollen index for eight pollen types with a personal allergy filter and three-day detail, contextual DWD bioweather, and the DWD forest fire danger index (WBI, shown from level 3).
  - Every tile opens a detail view with explanations, scale bands and sources. Tiles can be hidden, and up to four favourites can be pinned to the Now card.
- **Past weather look-back:** DWD station observations for any calendar day over the last five years (average temperatures, rainy days, sunshine hours) or a single year since 2010, with expandable daily details.
- **Saved places and offline cache:** automatic location (XDG Location Portal on Linux, Android `LocationManager` on Android and Wear OS, with an IP fallback) or OpenStreetMap Nominatim city search with an optional federal state suffix (*Show state*). Up to ten saved places with live weather previews and a local JSON cache for offline starts.
- **Background notifications:** configurable for DWD warnings (with a minimum severity level), civil-protection warnings, rain in the next hour, nearby thunderstorms and personal pollen load. Linux uses the XDG Background Portal; Android and Wear OS use `WorkManager`.
- **Design, languages and units:** a flat, weather-aware design with an optional window tint that follows the current weather, custom flat weather icons, light/dark/system themes and high-contrast support. The UI is available in **German and English** with embedded translations. Units are configurable (`°C/°F/K`, `km/h–m/s–mph–kn–Bft`, `hPa/mmHg/inHg`, `mm/in`, `m/km`) and the 12/24-hour clock follows the system.

## Platforms

### Linux (GNOME / GTK4 & libadwaita)

The desktop app is written in Rust with GTK4, libadwaita and libshumate. It uses an adaptive two-column layout on wide screens, OpenFreeMap vector tiles in the radar map, a configurable weather background and keyboard shortcuts: `Ctrl+L` chooses a location, `Ctrl+,` opens Settings, `Ctrl+R` or `F5` refreshes, and `Space` starts or pauses the radar loop.

#### GNOME Notification Center widget

An optional GNOME Shell extension replaces the built-in GNOME Weather widget in the notification center (GNOME 48–51). It shows current weather, 24-hour range, wind and gusts, DWD and civil-protection warnings, rain and thunderstorm nowcasts, a 5-hour forecast, sun times and UV / personal pollen / AQI badges. It matches the app's flat cards and weather tint, runs independently even when Regenschirm is closed, and is enabled under **Settings → Notifications → Replace GNOME Weather widget**. On Wayland, log out and back in once after the first installation or an update.

<p align="center">
  <img src="screenshots/gnome-weather-widget.png" width="320" alt="Regenschirm GNOME Notification Center widget showing current conditions, a two-hour dry nowcast, a five-hour forecast and sunset time">
</p>

### Android

A native Material 3 app (`android/app`) built with Jetpack Compose. It shares the same Rust core through `crates/regenschirm-ffi`, uses MapLibre with OpenFreeMap vector tiles, supports an adaptive two-column layout on tablets and foldables, and runs background checks with `WorkManager` — without Google Play Services, Firebase or Google Maps.

Download `Regenschirm-v<version>-android.apk` from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and open it on the device (allow installing unknown apps for your browser or file manager). It is distributed on GitHub, not through Google Play.

The app ships **six Jetpack Glance homescreen widgets**, refreshed in the background every 30 minutes:

1. **Weather now** — current weather with an umbrella-shaped 2×2 layout and compact/wide variants.
2. **Weather 24 h** — the next 24 hours as a strip or list.
3. **Weather week** — five days in columns or six rows.
4. **Full forecast** — current weather, next 24 hours and the week in one card.
5. **Air quality** — AQI pill or a 2×2 card with the five-band scale.
6. **Rain radar** — a round radar scope with up to six animated DWD rain frames and the rain nowcast.

<p align="center">
  <img src="screenshots/android-nina-warning.png" width="280" alt="Regenschirm on Android showing an active NINA civil-protection warning with red alert tint, banner and full official instructions">
  &nbsp;&nbsp;
  <img src="screenshots/android-widgets.png" width="280" alt="Regenschirm Android homescreen widgets: weather now umbrella widget, circular rain radar widget, air quality widget and full forecast widget">
</p>

### Wear OS

A standalone Wear OS app (`android/wear`) built with Wear Compose Material 3 and rotary-crown support, again without Google Play Services. Swipeable pages cover the current weather, warnings and the DWD weather report, hourly and 10-day forecasts, all 14 measurements with detail views, a compact 100 km rain radar on OpenFreeMap dark tiles, past weather and settings — including voice search for cities. A Wear OS tile shows current weather, a 4-hour preview, the rain nowcast and a warning badge; three watchface complications cover temperature, rain nowcast and UV/AQI/pollen.

Download `Regenschirm-v<version>-wear.apk` from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it on the watch, for example with `adb install -r Regenschirm-v<version>-wear.apk`.

## Installation & building

### Linux — GitHub Flatpak repository (with automatic updates)

The repository is hosted on [GitHub Pages](https://bartkrauler.github.io/Regenschirm/). It uses the GNOME 51 runtime from Flathub, so add that runtime repository if you have not already:

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists --no-gpg-verify regenschirm https://bartkrauler.github.io/Regenschirm/repo/
flatpak install --user regenschirm io.github.bartkrauler.Regenschirm
```

Afterwards, `flatpak update` or GNOME Software installs new releases automatically.

### Linux — GitHub Release (Flatpak bundle)

Download the latest `Regenschirm-v<version>-x86_64.flatpak` file from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it:

```sh
flatpak install --user Regenschirm-v<version>-x86_64.flatpak
```

### Linux — build from source (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51` and `org.freedesktop.Sdk.Extension.rust-stable//26.08`:

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

### Android & Wear OS — build from source

Requires JDK 21, the Android SDK with NDK and `cargo-ndk`. The native Rust libraries are built automatically by Gradle:

```sh
cd android
./gradlew :app:assembleDebug
./gradlew :wear:assembleDebug
```

Release builds are R8-minified. CI builds and tests both apps (`.github/workflows/ci.yml`). The release workflow signs the APK with the key from the `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD` repository secrets when they are set; otherwise it falls back to a debug key, which is installable but requires uninstalling an existing app before updating.

## Usage notes

- **Settings** are grouped into **General**, **Tiles** and **Notifications**. Under **Tiles**, each dashboard card can be shown or hidden and pinned to the Now card; up to four pinned cards fit, and a fifth replaces the oldest.
- **Weather background** can be disabled under **Settings → General → Appearance** if you prefer a neutral window.
- **Radar:** toggle rain, thunderstorms and warning polygons directly on the map. The playbar steps through the 5-minute frames; dragging the slider pauses playback.
- **Keyboard (Linux):** `Ctrl+L` chooses a location, `Ctrl+,` opens Settings, `Ctrl+R` or `F5` refreshes, and `Space` starts or pauses the radar loop.

## Data Sources

No API keys are required.

- Weather, warnings, radar, lightning & text reports: [Deutscher Wetterdienst (DWD)](https://www.dwd.de) via [Bright Sky](https://brightsky.dev), [DWD Open Data](https://opendata.dwd.de) & [DWD GeoServer](https://maps.dwd.de)
- Civil-protection warnings (NINA / MoWaS, KATWARN, BIWAPP, LHP, police): [BBK / warnung.bund.de](https://warnung.bund.de)
- Pollen, UV index, bioweather & forest fire danger: [Deutscher Wetterdienst (DWD)](https://opendata.dwd.de)
- Air quality & regional pressure grid: [Open-Meteo](https://open-meteo.com) (CAMS & DWD ICON, CC BY 4.0)
- Sun & moon times: [sunrise-sunset.org](https://sunrise-sunset.org)
- Vector map tiles: [OpenFreeMap](https://openfreemap.org), [OpenMapTiles](https://openmaptiles.org) & [OpenStreetMap](https://www.openstreetmap.org/copyright); city search: [Nominatim](https://nominatim.org)
- IP location fallback: [ipwho.is](https://ipwho.is)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).
