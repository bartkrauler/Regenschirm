<p align="center">
  <img src="screenshots/header.jpg" alt="Regenschirm — The Open-Source Weather App for Linux, Android &amp; Wear OS" width="100%">
</p>

<p align="center"><strong>A native, international weather app built on official national meteorological services instead of one global API.</strong></p>

<p align="center">
  Germany (DWD) is the full-featured reference provider, joined by 29 other national services across Europe, North America, Asia and Indonesia, plus official CAP v1.2 weather warnings from 25 African national meteorological services — with Open-Meteo and MeteoAlarm as fallback everywhere else. One shared Rust core serves Linux (GNOME&nbsp;/&nbsp;GTK4 &amp; libadwaita), Android (Jetpack Compose&nbsp;/&nbsp;Material&nbsp;3) and Wear&nbsp;OS (standalone), with no API keys and no Google Play Services, Firebase or Google Maps.
</p>

<p align="center">
  <a href="https://github.com/bartkrauler/Regenschirm/releases/latest"><strong>Download</strong></a>
  &nbsp;·&nbsp;
  <a href="#what-it-does">Platforms</a>
  &nbsp;·&nbsp;
  <a href="#install">Install</a>
  &nbsp;·&nbsp;
  <a href="#availability-and-features">Availability</a>
  &nbsp;·&nbsp;
  <a href="#data-sources">Data Sources</a>
  &nbsp;·&nbsp;
  <a href="#license">License</a>
</p>

> [!NOTE]
> **Not an official app.** Regenschirm is an independent project and is neither affiliated with nor endorsed by the national weather services mentioned in this README; it merely uses their publicly available weather data.

## What it does

<table>
<tr>
<td width="33%" valign="top">

### Official national weather data

30 national meteorological services provide their own forecasts, station observations, warnings and — where published — radar feeds, chosen offline by country; in 25 African countries, official CAP v1.2 warnings with polygons come from the national services on top of the Open-Meteo forecast fallback. Everywhere else, Open-Meteo and MeteoAlarm step in. Features a provider cannot honestly supply are hidden automatically.

</td>
<td width="33%" valign="top">

### Radar, alerts and deep details

Interactive OpenFreeMap radar, precipitation-type, animated wind-flow, WMS forecast model, thunderstorm monitor, station and road-weather layers, official weather, coastal/inland-lake and civil-protection alerts (NINA, VMA, CAP) with per-place filters and official storm-surge/avalanche links, 16 configurable metric tiles, an opt-in ensemble confidence band and 1991–2020 climate normals.

</td>
<td width="33%" valign="top">

### One Rust core, three native apps

One shared Rust core (<code>crates/regenschirm-core</code>) powers Linux, Android and Wear&nbsp;OS with no API keys, no Google Play Services, an offline JSON cache, saved-place comparison, background alerts and 9 UI languages.

</td>
</tr>
</table>

<table>
<tr>
<td width="55%">
<img src="screenshots/linux.png" alt="Regenschirm on Linux showing current weather with rain nowcast, DWD warning, 48-hour forecast, 10-day outlook and interactive OpenFreeMap rain radar with warning polygons" width="100%">
</td>
<td valign="middle">

### Linux desktop (GTK4 &amp; libadwaita)

Written in Rust with GTK4, libadwaita and libshumate. Uses an adaptive two-column layout on wide screens, OpenFreeMap vector tiles in the radar map, a configurable weather background and keyboard shortcuts (`Ctrl+L`, `Ctrl+,`, `Ctrl+R`/`F5`, `Space`).

### GNOME Shell search provider

Search for a saved place, your current location or “weather”/“Wetter” right from the GNOME overview to see up to three results with temperature, condition and rain nowcast (`io.github.bartkrauler.Regenschirm.SearchProvider`). Runs on demand over D-Bus without opening a window; on Flatpak, enable Regenschirm under **Settings → Search**.

</td>
</tr>
</table>

<table>
<tr>
<td valign="middle">

### GNOME Notification Center widget

An optional GNOME Shell extension replaces the built-in GNOME Weather widget in the notification center (GNOME 48–51). It fetches one compact snapshot from the shared Rust core over D-Bus (`WidgetData.GetSnapshot`), following the same provider set, warnings, civil-protection alerts, rain and thunderstorm nowcasts, 24-hour range, wind and gusts, 5-hour forecast, sun times and UV / personal pollen / AQI badges as the app.

It matches the app's flat cards and weather tint, runs independently even when Regenschirm is closed, and is enabled under **Settings → Notifications → Replace GNOME Weather widget**. On Wayland, log out and back in once after the first installation or an update.

</td>
<td width="340" align="center">
<img src="screenshots/gnome-weather-widget.png" alt="Regenschirm GNOME Notification Center widget showing current conditions, a two-hour dry nowcast, a five-hour forecast and sunset time" width="320">
</td>
</tr>
</table>

<table>
<tr>
<td width="52%" align="center">
<img src="screenshots/android-nina-warning.png" alt="Regenschirm on Android showing an active NINA civil-protection warning with red alert tint, banner and full official instructions" width="47%">
&nbsp;
<img src="screenshots/android-widgets.png" alt="Regenschirm Android homescreen widgets: weather now umbrella widget, circular rain radar widget, air quality widget and full forecast widget" width="47%">
</td>
<td valign="middle">

### Android (Material 3)

A native Jetpack Compose app (`android/app`) sharing the same Rust core through `crates/regenschirm-ffi`. Uses MapLibre with OpenFreeMap vector tiles, supports an adaptive two-column layout on tablets and foldables, and runs background checks with `WorkManager` — without Google Play Services, Firebase or Google Maps.

### Six Jetpack Glance homescreen widgets

Refreshed in the background every 30 minutes:

1. **Weather now** — umbrella-shaped 2×2 layout plus compact/wide variants.
2. **Weather 24 h** — next 24 hours as a strip or list.
3. **Weather week** — five days in columns or six rows.
4. **Full forecast** — current weather, 24 hours and week in one card.
5. **Air quality** — AQI pill or 2×2 five-band card.
6. **Rain radar** — round radar scope with up to six animated frames and nowcast.

</td>
</tr>
</table>

<table>
<tr>
<td valign="middle">

### Wear OS (standalone)

A standalone Wear Compose Material 3 app (`android/wear`) with rotary-crown support, again without Google Play Services. Its home screen pairs a full-screen current-weather hero with half-height preview pills for warnings, weather report, next 48 hours, next days, static rain radar, tinted measurements, past weather and settings (including voice city search) — empty sections are hidden automatically.

### Tile and watchface complications

Tap a pill for the full view, pull down to refresh, and turn the rotary crown to scroll lists or zoom the radar map. Includes a Wear OS tile (current weather, 4-hour preview, rain nowcast and warning badge) and three watchface complications for temperature, rain nowcast and UV/AQI/pollen.

</td>
<td width="44%" align="center">
<img src="screenshots/wear-home.png" alt="Regenschirm on Wear OS showing the full-screen current weather hero with temperature, high/low, feels-like, wind and rain nowcast" width="47%">
&nbsp;
<img src="screenshots/wear-pills.png" alt="Regenschirm on Wear OS showing the next 48 hours and next days preview pills" width="47%">
</td>
</tr>
</table>

## At a glance

| | |
|---|---|
| **Platforms** | **Linux** (GNOME / GTK4, libadwaita & libshumate; GNOME 48–51 widget extension), **Android** (Jetpack Compose / Material 3), **Wear OS** (standalone Wear Compose Material 3) |
| **Core** | One shared Rust core (`crates/regenschirm-core`); Android & Wear OS via `crates/regenschirm-ffi` |
| **Accounts & tracking** | None — no API keys, no Google Play Services, no Firebase, no Google Maps |
| **Providers** | 30 national meteorological services (Germany / DWD as reference) + 25 African national CAP v1.2 warning services + Open-Meteo & MeteoAlarm fallback |
| **Languages** | 9 UI languages: Deutsch, English, Español, Français, Svenska, Norsk (Bokmål), Dansk, Suomi, Polski |
| **Distribution** | [FlatPark](https://flatpark.org/apps/io.github.bartkrauler.Regenschirm/), Flatpak and F-Droid via GitHub Pages (automatic updates); Flatpak bundle and Android & Wear OS APKs on [GitHub Releases](https://github.com/bartkrauler/Regenschirm/releases) |
| **License** | [GPL-3.0-or-later](LICENSE) — independent project, not affiliated with any weather service |

## Install

No API keys or accounts are required. Prebuilt packages are available on the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page, and Linux users can add the Flatpak repository for automatic updates.

### Linux — FlatPark (signed, automatic updates)

[![Get it on FlatPark](https://flatpark.org/badges/get-it-on-flatpark.svg)](https://flatpark.org/apps/io.github.bartkrauler.Regenschirm/)

```sh
flatpak remote-add --if-not-exists --user flatpark https://dl.flatpark.org/flatpak.flatpakrepo
flatpak install --user flatpark io.github.bartkrauler.Regenschirm
```

### Linux — GitHub Flatpak repository (automatic updates)

Hosted on [GitHub Pages](https://bartkrauler.github.io/Regenschirm/) and built on the GNOME 51 runtime from Flathub:

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists --no-gpg-verify regenschirm https://bartkrauler.github.io/Regenschirm/repo/
flatpak install --user regenschirm io.github.bartkrauler.Regenschirm
```

Afterwards, `flatpak update` or GNOME Software installs new releases automatically.

### Android & Wear OS

- **Android (F-Droid repository, automatic updates):** add `https://bartkrauler.github.io/Regenschirm/fdroid/repo` in your F-Droid client (SHA-256 fingerprint: `95346747C7E8DFBCF25FFA195FC4458218B63F852CAECDAF89C0CE4BCD319196`; QR code and direct link on the [repository page](https://bartkrauler.github.io/Regenschirm/fdroid/repo/index.html)). Serves the Android phone APK signed with the same release key as GitHub Releases.
- **Android (manual APK):** download `Regenschirm-v<version>-android.apk` from [Releases](https://github.com/bartkrauler/Regenschirm/releases) and open it on your device (allow installing unknown apps for your browser or file manager). Distributed on GitHub, not Google Play.
- **Wear OS:** download `Regenschirm-v<version>-wear.apk` from [Releases](https://github.com/bartkrauler/Regenschirm/releases) and install it on the watch, for example with `adb install -r Regenschirm-v<version>-wear.apk`.

<details>
<summary><strong>Linux — Flatpak bundle (manual download)</strong></summary>

Download the latest `Regenschirm-v<version>-x86_64.flatpak` file from the [Releases](https://github.com/bartkrauler/Regenschirm/releases) page and install it:

```sh
flatpak install --user Regenschirm-v<version>-x86_64.flatpak
```

</details>

<details>
<summary><strong>Build from source (Linux Flatpak, Android &amp; Wear OS)</strong></summary>

#### Linux (Flatpak)

Requires `flatpak-builder`, `org.gnome.Sdk//51` and `org.freedesktop.Sdk.Extension.rust-stable//26.08`:

```sh
flatpak-builder --user --install --force-clean build-dir io.github.bartkrauler.Regenschirm.json
```

#### Android & Wear OS

Requires JDK 21, the Android SDK with NDK and `cargo-ndk`. The native Rust libraries are built automatically by Gradle:

```sh
cd android
./gradlew :app:assembleDebug
./gradlew :wear:assembleDebug
```

Release builds are R8-minified. CI builds and tests both apps (`.github/workflows/ci.yml`). The release workflow signs the APK with the key from the `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD` repository secrets when they are set; otherwise it falls back to a debug key, which is installable but requires uninstalling an existing app before updating. When the separate `FDROID_KEYSTORE_BASE64`, `FDROID_KEYSTORE_PASSWORD`, `FDROID_KEY_ALIAS` and `FDROID_KEY_PASSWORD` secrets are configured, the release workflow also publishes the Android phone APK to the self-hosted F-Droid repository on GitHub Pages (`/fdroid/repo`).

</details>

## Availability and features

The provider is chosen offline from the place's country (Natural Earth polygons plus precise national borders from swisstopo, geoBoundaries and OpenStreetMap, with a small coastline tolerance for harbour cities). Germany (DWD) is the full-featured reference provider; 29 further national services supply their own official data, and in 25 African countries Open-Meteo forecasts are paired with the national meteorological services' official CAP v1.2 warning feeds (including polygons). Open-Meteo with MeteoAlarm covers everywhere else. Unsupported sections are hidden automatically rather than shown empty.

Three cross-provider extras work everywhere and are credited in the sources footer: **aurora** (NOAA SWPC OVATION probability + 3-day Kp forecast, scored with darkness and cloud cover where reported; the contextual tile appears only when relevant), the opt-in **confidence band** in the 48-hour chart (Open-Meteo Ensemble API; MeteoSwiss daily rows additionally show their native 10–90 % precipitation range) and the **1991–2020 climate normal** context line under the hero (Open-Meteo archive, fetched lazily once per place and cached immutably).

<details>
<summary><strong>Availability by country (30 national forecast providers + 25 African CAP warning services + global fallback)</strong></summary>

`✓` means implemented for that provider, `—` means the section is hidden there. Frame ranges and horizons differ per service; see the notes below for details.

| Country / region (provider) | Forecast¹ | Station observations² | Rain radar³ | Rain nowcast⁴ | Warnings⁵ | Civil alerts | Lightning / storm nowcast⁶ | Past weather | Text report | Pollen · Bioweather · Fire danger⁷ | River level⁸ |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Germany (DWD) | 10 days | ✓ | ✓ −2 h … +2 h, 5 min | ✓ | ✓ + polygons | ✓ NINA | ✓ map + nowcast | ✓ | ✓ VHDL01 | ✓ · ✓ · ✓ | ✓ PEGELONLINE |
| Austria (GeoSphere) | ~3 days · 10 (default) | ✓ TAWES | — | ✓ INCA | ✓ + polygons | — | — | ✓ SPARTACUS | — | — · — · — | — |
| Sweden (SMHI) | 10 days | ✓ METOBS | ✓ past only | — | ✓ + polygons | ✓ VMA | — | — | — | ✓ · — · ✓ FWIF | — |
| Norway incl. Svalbard (MET Norway) | 9 days | — model only | — | ✓ Nowcast API | ✓ + polygons | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Denmark & Greenland (DMI) | ~3 days · 10 (default) | ✓ MetObs | — | — | ✓ MeteoAlarm (DK) | — | ✓ map + nowcast | ✓ ClimateData | — | — · — · — | — |
| Finland (FMI) | 10 days | ✓ | — | — | ✓ CAP + polygons | — | ✓ map + nowcast | ✓ | — | — · — · — | — |
| USA & Puerto Rico (NOAA/NWS) | 7 days | ✓ | ✓ past ~2 h, 10 min | — | ✓ + polygons | ✓ CAP civil | — | ✓ ERA5 archive | ✓ Area Forecast Discussion | — · — · — | ✓ NWPS |
| Canada (ECCC) | 7 days | ✓ Citypage | ✓ −2 h … +1 h, 6 min | ✓ radar +1 h | ✓ + polygons | — | — | ✓ climate-daily | ✓ Citypage texts | — · — · — | — |
| Switzerland (MeteoSwiss) | 9 days + hourly ICON-CH1 (Open-Meteo)¹ | ✓ SwissMetNet | — | — | ✓ MeteoAlarm + polygons | — | — | ✓ SwissMetNet | — | ✓ · — · — | — |
| Ireland (Met Éireann) | 10 days | ✓ stations | — | — | ✓ + polygons | — | — | — | ✓ National forecast | — · — · — | — |
| Poland (IMGW-PIB) | 10 days (Open-Meteo)¹ | ✓ Synop | — | — | ✓ list-only | — | — | — | — | — · — · — | ✓ IMGW |
| Lithuania (LHMT) | 7 days | ✓ | — | — | ✓ MeteoAlarm | — | — | ✓ | — | — · — · — | — |
| Luxembourg (MeteoLux) | 5 days | ✓ HVD | — | — | ✓ MeteoAlarm + vigilances | — | — | — | ✓ MeteoLux | — · — · — | — |
| Hong Kong (HKO) | 9 days (Open-Meteo hourly)¹ | ✓ | — | — | ✓ warningInfo | — | — | ✓ ERA5 archive | ✓ flw | — · — · — | — |
| Singapore (NEA / MSS) | 10 days (4 native + Open-Meteo)¹ | ✓ | ✓ past ~2 h, 5 min | ✓ 2-hour | — | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Czechia (ČHMÚ) | 10 days (Open-Meteo)¹ | ✓ | ✓ −2 h … +60 min, 5 min | ✓ radar +1 h | ✓ MeteoAlarm | — | — | ✓ daily file | ✓ national report | — · — · — | — |
| Croatia (DHMZ) | 7 days (Open-Meteo fallback)¹ | ✓ | — | — | ✓ MeteoAlarm + polygons | — | — | — | — | — · ✓ · ✓ | — |
| Slovenia (ARSO) | 5 days · 10 (default) | ✓ | ✓ 1 frame | — | ✓ MeteoAlarm | — | — | — | ✓ regional | — · — · — | — |
| Iceland (IMO) | 10 days (xmlweather.vedur.is) | ✓ | — | — | ✓ CAP + polygons | — | — | ✓ AWS hourly | — | — · — · — | — |
| Belgium (RMI / KMI) | 10 days (Open-Meteo)¹ | ✓ | — | — | ✓ MeteoAlarm | — | — | ✓ aws_1day | — | — · — · — | — |
| Estonia (Ilmateenistus) | 10 days (4-day Ilmateenistus daily + Open-Meteo days 5–10; Open-Meteo hourly)¹ | ✓ | ✓ −2 h … +90 min, 5 min | ✓ radar +90 min | ✓ MeteoAlarm + hoiatus | — | — | — | ✓ forecast.php | — · — · — | — |
| Romania (ANM) | 10 days (Open-Meteo)¹ | ✓ | — | — | ✓ MeteoAlarm | — | — | — | — | — · — · — | — |
| Italy, San Marino & Vatican (Protezione Civile — Radar-DPC + Meteo AM) | 5 days (Meteo AM, Open-Meteo fallback)¹ | ✓ Meteo AM | ✓ past ~1 h, 5 min | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Japan (JMA) | 8 days daily (7-day JMA weekly + today; Open-Meteo hourly)¹ | ✓ AMeDAS | ✓ −1 h … +60 min, 5 min | ✓ radar +60 min | ✓ list-only | — | — | ✓ ERA5 archive | ✓ overview | — · — · — | — |
| Hungary (HungaroMet) | 10 days (Open-Meteo)¹ | — model only | ✓ past ~2 h, 5 min | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Netherlands (KNMI) | 10 days (Open-Meteo)¹ | — model only | ✓ past ~50 min, 10 min | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Portugal (IPMA) | 10 days (5-day IPMA daily + Open-Meteo days 6–10; Open-Meteo hourly)¹ | ✓ | — | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Latvia (LVĢMC) | 8 days (today + 7-day CKAN datastore) | ✓ | — | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Indonesia (BMKG) | 3 days · 10 (default) | — model only | — | — | ✓ CAP v1.2 + polygons | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Israel (IMS) | 7 days daily (4-day IMS + Open-Meteo days 5–7; Open-Meteo hourly)¹ | — model only | — | — | ✓ MeteoAlarm | — | — | ✓ ERA5 archive | — | — · — · — | — |
| 25 African countries (Open-Meteo + national CAP feeds) | 10 days (Open-Meteo)¹ | — model only | — | — | ✓ CAP v1.2 + polygons | — | — | ✓ ERA5 archive | — | — · — · — | — |
| Everywhere else (Open-Meteo fallback) | 10 days | — model only | — | — | ✓ MeteoAlarm (Europe) | — | — | ✓ ERA5 archive | — | — · — · — | ✓ GB, FR |

</details>

<details>
<summary><strong>Notes on the availability table (¹–⁸)</strong></summary>

- **¹ Provider horizon.** The 48-hour chart is available in every row; the outlook list is as long as the provider's horizon. In Switzerland the outlook is MeteoSwiss's 9-day daily forecast while the hourly chart comes from Open-Meteo's MeteoSwiss ICON-CH1 model; in Czechia, Hong Kong, Singapore, Belgium, Estonia, Romania, Italy, Poland, Slovenia, Japan, Hungary, Portugal, Latvia and the Netherlands the hourly chart comes from Open-Meteo where no national hourly series is used (and in Czechia, Belgium, Estonia, Romania, Italy, Poland, Japan, Hungary, Portugal and the Netherlands the whole forecast where applicable), always labelled and credited separately; in 25 African CAP-feed countries the whole forecast comes from Open-Meteo and is labelled and credited separately, while in Indonesia BMKG supplies the 3-day forecast and Open-Meteo the days 4–10 extension. Where the national horizon is short, Open-Meteo/ECMWF fills days 4–10 for Austria, Denmark and Greenland, days 5–10 for Estonia, days 6–10 for Portugal and days 6–10 for Slovenia by default (switchable in Settings → Outlook); the extended rows are labelled and the sources footer credits Open-Meteo. Indonesia's BMKG forecast extends from 3 to 10 days the same way.
- **² Current conditions.** Current conditions measured at the nearest station (named in the Now card where the provider reports one); otherwise the current values come straight from the forecast model.
- **³ Rain radar.** The map section appears where the provider supplies radar, warning polygons, lightning, forecast model layers or station markers. Cadence and forecast range are properties of each service: DWD animates 5-minute steps two hours back and ahead; ECCC adds extrapolated frames up to one hour ahead; NWS and SMHI are past-only (SMHI always shows its national composite); ČHMÚ shows PseudoCAPPI frames two hours back and one hour ahead (5-minute steps, the upcoming hour from the forecast TAR); ARSO a single national SRD-3 composite frame; DPC 12 past frames at 5-minute steps (about one hour) of the Radar-DPC SRI WMS layer; Estonia the national composite two hours back plus nowcast frames 90 minutes ahead (5-minute steps, Ilmateenistus GeoServer WMS); Singapore NEA's rain-area images of the current SGT day (5-minute steps, Beta API; 70/240/480 km product selected by the radar-area setting); Japan the JMA precipitation nowcast tiles (12 past frames plus 12 forecast frames at 5-minute steps; tile zoom follows the radar-area setting); Hungary the national PseudoCAPPI reflectivity composite (24 past frames at 5-minute steps, decoded from NetCDF-3 ZIPs); and the Netherlands KNMI reflectivity composites (6 past frames at 10-minute steps via the anonymous WMS — a shared quota applies, see below). The configurable radar area (100–500 km) applies to DWD, NWS, ECCC, Estonia, Singapore, Japan and the Netherlands. Germany additionally offers the DWD satellite composite, DWD ICON forecast model layers (temperature, wind, 3-hour precipitation via WMS on a unified radar-to-model timeline), DWD HymecNG precipitation-type radar (past & current slots), animated ICON 10 m wind-flow particles (WCS) and the DWD SWSMOS road-weather station layer; Canada offers ECCC GeoMet HRDPS forecast model layers (temperature, wind, precipitation, +48 h); Japan offers the Himawari-9 Band 13 infrared satellite image (latest available scan via NASA GIBS). Viewport-clustered weather station markers are available across wired national station providers.
- **⁴ Rain nowcast.** The “rain within the next two hours” line in the Now card (and its background notification), derived separately from the radar animation. In Canada the line uses the radar's extrapolated frames and covers one hour; in Singapore it comes from NEA's 2-hour area forecast; in Czechia from radar frames plus the forecast TAR; in Estonia from the composite and nowcast WMS frames and covers 90 minutes ahead (a dry outlook stays hidden rather than claiming two dry hours); in Japan from the nowcast tiles and covers 60 minutes ahead (same hidden-dry rule).
- **⁵ Warnings.** Official warnings listed below the Now card (in Germany including coastal and inland-lake warnings alongside commune warnings, with scope badges). Warning polygons are drawn on the map wherever the provider publishes them: Germany, Sweden, the USA/Puerto Rico, Canada, Norway, Finland, Austria, Switzerland and Ireland (county polygons), Iceland (CAP polygons), Croatia (MeteoAlarm polygons), and other MeteoAlarm feeds with inline polygons or the bundled offline EMMA_ID region outlines (including Portugal, Latvia and Israel); in 25 African countries, official CAP v1.2 warning polygons come from the national meteorological services' RSS/Atom CAP feeds (ClimWeb and ONM Algeria) and are filtered to the place; Indonesia's BMKG CAP RSS feed supplies nationwide CAP v1.2 warnings with polygons, also filtered to the place. Elsewhere they stay list-only (e.g. HKO warningInfo, IMGW voivodeship warnings, JMA Japanese warnings). In coastal and alpine regions, contextual links point straight to official storm-surge and avalanche services.
- **⁶ Lightning / storm nowcast.** Lightning/storm data: Germany draws thunderstorm cells with motion arrows, thunderstorm clusters with historical tracks and lightning forecast areas on the map, plus an interactive **Storm monitor**; Denmark/Greenland and Finland draw their recent lightning strikes on the map and also use the data for the storm-nowcast line and notifications.
- **⁷ Pollen · Bioweather · Fire danger.** Pollen index and bioweather are DWD (Germany) only (eight DWD pollen types); in Switzerland the pollen tile shows measured MeteoSwiss concentrations for seven species mapped to load classes; Sweden uses the Pollenrapporten / NRM daily pollen forecast; everywhere else in Europe the pollen tile shows the Open-Meteo / CAMS pollen forecast for six species. DHMZ provides daily bioweather and forest fire danger for Croatia, SMHI forest fire danger for Sweden, and DWD both forest fire danger (WBI) and grassland fire danger (GLFI) for Germany. The official UV index is published for Germany (DWD), Canada (ECCC), Luxembourg (MeteoLux), Hong Kong (HKO), Singapore (NEA), Croatia (DHMZ) and Estonia (Ilmateenistus) — everywhere else the UV tile shows the Open-Meteo/CAMS hourly curve. Air quality (European AQI) falls back to Open-Meteo / CAMS, after FMI SILAM in Finland and MET Norway in Norway; the regional pressure analysis and sun/moon times are available in all rows, including the fallback.
- **⁸ River level.** River-level gauge, shown only while elevated or an official threshold applies: PEGELONLINE in Germany (above the mean high-water mark), NOAA NWPS in the USA and Puerto Rico (active flood category), Environment Agency flood-monitoring in Great Britain and Vigicrues / Hub'Eau in France (official flood warning or vigilance level ≥ 2), and IMGW-PIB gauges in Poland (official warning threshold). The value is the measured water level at the gauge, not a forecast.

</details>

<details>
<summary><strong>Country-specific limitations</strong></summary>

- **Germany (DWD):** the reference provider — every feature in the table is available, including radar forecast frames, HymecNG precipitation-type radar, ICON WMS forecast layers, animated ICON wind-flow particles, thunderstorm monitor with cell motion arrows and cluster tracks, SWSMOS road-weather stations, coastal and inland-lake warnings, NINA civil-protection alerts, pollen, bioweather, and both forest (WBI) and grassland (GLFI) fire danger.
- **Austria (GeoSphere):** short ~3-day AROME horizon and no radar; national warning polygons are drawn on the map, and the INCA nowcast still provides the two-hour rain line. Past weather comes from the SPARTACUS gridded analysis (a synthesised day), not from a single station.
- **Sweden (SMHI):** radar is the past-only national composite at ~2 km pixels — no +2 h forecast frames — with SMHI's colours mapped onto Regenschirm's shared mm/h palette. No past-weather look-back (the corrected archive we found is a whole-series download, too heavy to fetch per day), and VMA civil alerts are matched by county name rather than polygons. Forest fire danger (FWIF) is included.
- **Norway incl. Svalbard (MET Norway):** model-only current conditions (no station observations) and no radar — MET Norway's Radar 2.0 image parameters are not published, so overlays could not be georeferenced reliably; MetAlerts warning polygons are drawn on the map, and the Nowcast API covers the rain-nowcast line instead. Past weather is served from the Open-Meteo ERA5 archive.
- **Denmark & Greenland (DMI):** warnings come from MeteoAlarm for Denmark (Greenland has no MeteoAlarm feed), and radar is not served (HDF5 only). The HARMONIE horizon is ~3 days (Greenland uses a different model collection). Lightning strikes from MetObs are drawn on the map and feed the storm-nowcast line.
- **Finland (FMI):** no radar — FMI's WMS is evaluation-only in its terms of service, so it is not used. CAP warning polygons and recent lightning strikes are drawn on the map; station observations and archive history are available.
- **USA & Puerto Rico (NWS):** radar is past-only (10-minute RIDGE2 frames, ~2 hours back) and there is no Now-card rain-nowcast line. Past weather is served from the Open-Meteo ERA5 archive rather than NWS station records. Civil alerts are the civil/safety categories of the same CAP feed (e.g. Civil Emergency Message, evacuation, shelter-in-place, AMBER). The river-level tile uses NOAA NWPS and appears only while a nearby gauge reports an active flood category.
- **Canada (ECCC):** the 7-day forecast is built from Citypage half-day periods; the radar's extrapolated frames drive the rain-nowcast line one hour ahead, and GeoMet adds HRDPS continental forecast model layers (temperature, wind and precipitation up to 48 hours ahead). Canada additionally gets the official UV index.
- **Switzerland (MeteoSwiss):** the outlook comes from MeteoSwiss's localised 9-day point forecast, including its native 10 %/90 % daily precipitation quantiles. The 48-hour chart uses Open-Meteo's MeteoSwiss ICON-CH1 model (credited separately) because MeteoSwiss's hourly CSV files are ~33 MB per parameter. Current conditions and past weather come from the SwissMetNet stations (10-minute values; history from the daily station files). Pollen comes from the MeteoSwiss pollen stations: measured daily concentrations for seven species (alder, birch, hazel, beech, ash, oak, grasses), mapped to the existing load classes with fixed orientation thresholds — the stations do not publish a forecast, so only today's measurement is shown. Warnings and polygons come from MeteoAlarm Switzerland. No radar and no rain-nowcast line.
- **Ireland (Met Éireann):** the 10-day forecast comes from the Met Éireann HARMONIE + ECMWF point forecast (hourly for about 50 hours, then 3-hourly and 6-hourly to day 10), current conditions from the 25 `obs_present.xml` stations, the national text forecast from `National.json`, and county warnings from `warning_IRELAND.json` — warning areas are drawn as county polygons. No radar (the Met Éireann open data portal requires a login for radar products) and no past-weather look-back.
- **Poland (IMGW-PIB):** forecast and hourly chart come from Open-Meteo and are credited separately in the footer; current conditions come from the IMGW Synop stations, warnings from `warningsmeteo` (matched to your voivodeship, list-only — IMGW publishes county TERYT lists, not polygons, and only in Polish), and the river-level tile from IMGW hydrological gauges appears only when the nearest gauge reaches its official warning threshold. No radar, no text report and no past-weather look-back.
- **Lithuania (LHMT):** 7-day place forecasts and automatic station observations/history from Meteo.lt; warnings come from MeteoAlarm Lithuania. No radar, rain nowcast, text report, UV index or country extras.
- **Luxembourg (MeteoLux):** 5-day metapp forecast, HVD station observations, text forecast, official UV index, and MeteoAlarm / MeteoLux vigilance warnings. No radar, rain nowcast, history or country extras.
- **Hong Kong (HKO):** current readings and UV from `rhrread` (nearest station from a fixed table), 9-day daily `fnd` outlook, `flw` text forecast and `warningInfo` warnings (list-only, no polygons); hourly chart and ERA5 history come from Open-Meteo. No radar, rain nowcast, civil alerts or country extras.
- **Singapore (NEA / MSS):** nearest-station temperature, humidity, rainfall and wind (knots converted to km/h), 2-hour area rain nowcast, weather-radar images (Beta `weather-radar-images` API; 70/240/480 km ranges, 5-minute steps continuing across SGT midnight, recoloured onto the shared mm/h palette; Singapore Open Data Licence), official UV, and a four-day outlook; Open-Meteo supplies the hourly chart and extends the daily outlook to ten days, plus ERA5 history. No warnings, text report or country extras.
- **Czechia (ČHMÚ):** national metadata and 10-minute station observations, daily history files, PseudoCAPPI 2 km radar past frames and forecast TAR with rain nowcast, and a national text report; forecast and hourly chart come from Open-Meteo, warnings from MeteoAlarm. No official UV, civil alerts or country extras.
- **Croatia (DHMZ):** station observations, 7-day forecast (Open-Meteo if the station is more than 30 km away or cannot be matched), official UV, daily DHMZ bioweather and forest fire danger, plus MeteoAlarm warnings and polygons. No radar, rain nowcast, history or text report.
- **Slovenia (ARSO):** station observations, national/regional text forecasts, one national SRD-3 radar composite frame and MeteoAlarm warnings; hourly chart comes from Open-Meteo and the 5-day national horizon extends to 10 days from Open-Meteo by default. No rain nowcast, history, UV index or civil alerts.
- **Iceland (IMO):** nearest AWS station observations (10-minute latest, hourly fallback), AWS hourly history, active CAP warnings with polygons, and hourly forecasts from `xmlweather.vedur.is` (10-day horizon, shared Open-Meteo fallback). No radar, rain nowcast, text report, UV index or country extras.
- **Belgium (RMI / KMI):** AWS station observations, 10-minute current values and daily `aws_1day` history via WFS; forecast and hourly chart come from Open-Meteo and warnings from MeteoAlarm. No radar (RMI's radar WMS is not publicly usable — its GetMap/WCS answers HTTP 403 and the geo.be portal lists the radar as not publicly available), rain nowcast, text report, UV index or country extras.
- **Estonia (Ilmateenistus):** station observations, `forecast.php` text report and a 4-day official daily summary (Open-Meteo fills days 5–10 from the hourly records), official UV from the observations, radar composite and nowcast frames with a radar-derived rain nowcast (GeoServer WMS, two hours back plus 90 minutes ahead), and MeteoAlarm polygons plus `hoiatus.php` warnings without duplicates; hourly chart comes from Open-Meteo. No history or civil alerts.
- **Romania (ANM):** `starea-vremii` station observations (Web-Mercator coordinates converted to WGS84, `indisponibil` values treated as missing); forecast and hourly chart come from Open-Meteo and warnings from MeteoAlarm. No radar, rain nowcast, history, report, UV index or country extras.
- **Italy (Protezione Civile — Radar-DPC + Meteo AM):** Radar-DPC's SRI precipitation radar as a 1-hour animation of 12 past frames (5-minute steps) from its WMS; current observations and a 5-day hourly forecast come from Servizio Meteo AM (Open-Meteo fallback), ERA5 history from Open-Meteo and warnings from MeteoAlarm. No rain nowcast, text report or country extras.
- **Japan (JMA):** forecast, hourly chart and ERA5 history come from Open-Meteo (credited separately), plus a daily summary built from JMA's 7-day weekly forecast with today prepended; current conditions come from the nearest AMeDAS station, warnings from JMA's prefecture warning JSON (the office's main forecast area) and the overview text from `overview_forecast`; the precipitation nowcast shows 12 past frames plus 12 forecast frames (5-minute steps, timestamps in JST UTC+9) stitched from JMA's public nowcast tiles, and drives the rain-nowcast line. The map also offers a Himawari-9 infrared satellite layer via NASA GIBS (latest available image, no time slider). No radar image for the whole country outside the 2×2 tile window.
- **Hungary (HungaroMet):** forecast, hourly chart and ERA5 history come from Open-Meteo and warnings from MeteoAlarm; radar is the national PseudoCAPPI reflectivity composite — the newest 24 five-minute NetCDF-3 grids, inflated in pure Rust under a hard 4 MB cap and recoloured from dBZ onto the shared mm/h palette. No station line, rain nowcast, text report or country extras.
- **Netherlands (KNMI):** forecast, hourly chart and ERA5 history come from Open-Meteo and warnings from MeteoAlarm; radar comes from KNMI's anonymous WMS (reflectivity composites, 6 frames at 10-minute steps). That endpoint shares one quota across all anonymous users and allows one request per second per IP: Regenschirm caches frames for ten minutes, spaces requests, and pauses radar — showing the remaining shared quota under the map — when the budget runs out, without disturbing weather or warnings. No station line, rain nowcast, text report or country extras.
- **Skipped / deferred weather services:** **Météo-France** (`webservice.meteofrance.com` requires an extracted mobile JWT key, HTTP 401; the official `portail-api.meteofrance.fr` requires an account/API key), **MGM Türkiye** (`servis.mgm.gov.tr` is an undocumented website backend returning HTTP 500 without spoofed `Origin`/`Referer` headers and has no open-data licence), **KNMI forecast/observations** (`api.dataplatform.knmi.nl` returns HTTP 401 without an API key — only the anonymous radar WMS is used) and **MET Norway Frost station observations** (`frost.met.no` returns HTTP 401 without a client ID). **Atmo France** pollen also returns HTTP 401 without a token, and **FMI** publishes no pollen stored query; **Open-Meteo / CAMS** provides the European pollen fallback instead.
- **Deferred radar countries:** Australia (BOM), Taiwan (CWA), Malaysia (MET) and El Salvador (MARN) are not enabled — BOM blocks non-browser clients, Taiwan's products are too large to decode per frame, Malaysia serves opaque composite images without per-frame timestamps, and El Salvador's PNGs are 16-bit interlaced with no explicit open licence. EUMETNET OPERA is not used anywhere.
- **25 African CAP v1.2 warning countries (Algeria, Benin, Burkina Faso, Burundi, Chad, DR Congo, Djibouti, Ethiopia, Gambia, Ghana, Guinea, Guinea-Bissau, Kenya, Comoros, Liberia, Mali, Mauritania, Seychelles, Sierra Leone, Somalia, South Sudan, Sudan, Togo, Zambia, Zimbabwe):** forecasts, hourly chart and ERA5 history come from Open-Meteo (credited separately); official CAP v1.2 warnings with polygons come directly from each national meteorological service's RSS or Atom CAP feed (CC BY 4.0 for Algeria ONM, public domain for the 24 ClimWeb instances). Warnings are filtered to the point via their polygons; alerts without a polygon are skipped. Feed text follows the source language (EN/FR/PT/AR), and no radar, station line, text report or country extras are provided. Four further ClimWeb feeds (Malawi, Mozambique, Republic of the Congo, Niger) are not enabled due to oversized XML payloads, slow/unstable responses or stale content.
- **Everywhere else (Open-Meteo fallback):** forecast, past weather and the universal tiles (air quality, pressure analysis, sun/moon, UV curve) only — no radar, civil alerts, station line or country extras; river-level gauges from the Environment Agency (Great Britain) and Vigicrues / Hub'Eau (France) appear only while an official flood warning or elevated vigilance applies. Official warnings come from MeteoAlarm in most European countries (map polygons come from inline polygons or the bundled EMMA_ID region outlines, otherwise they stay list-only); outside Europe no warnings are shown. Places just offshore or on a border can briefly resolve to the fallback if they fall outside the tolerance of the country polygons. Open-Meteo also fills in current weather and the forecast when a national provider is temporarily unreachable, and the sources footer credits it while that fallback is active.

</details>

<details>
<summary><strong>All features &amp; 16 metric tiles</strong></summary>

- **Current weather, 48-hour chart & outlook** from the active national provider: precipitation types (rain, sleet, snow, hail) where reported, feels-like temperature, the nearest observation station where the provider has stations, and global solar irradiance where reported. The 48-hour chart switches between **Weather** (temperature and precipitation), **Precipitation** (radar lead-in, hourly amounts and rain probability) and **Wind** (hourly wind arrows, average wind and gusts) with interactive hour details; the outlook rows (length by provider) expand into morning, afternoon and evening periods plus wind. Austria, Denmark and Greenland extend their ~3-day horizon to 10 days and Slovenia its 5-day horizon to 10 days from Open-Meteo/ECMWF by default (Settings → Outlook switches it off; the extended tail is labelled and credited separately).
- **Interactive weather map: rain radar, model forecasts, wind flow, stations, storms & warnings** on OpenFreeMap vector maps (light and dark styles, no API key), shown wherever the provider supplies radar, warning polygons, lightning, forecast model layers or station markers: 5-minute DWD frames two hours back and two hours ahead, past-only animations for SMHI/NWS, extrapolated frames for ECCC, ČHMÚ PseudoCAPPI frames two hours back and one hour ahead, one ARSO SRD-3 national composite frame, a 1-hour Radar-DPC SRI animation (12 past frames, 5-minute steps), warning polygons in Germany (commune, coastal and inland-lake warnings), Sweden, the USA/Puerto Rico, Canada, Norway, Finland, Austria, Switzerland and Ireland (county polygons), Iceland (CAP polygons), MeteoAlarm inline and offline region outlines (including Croatia), and lightning strikes in Denmark/Greenland and Finland. Toggleable layers depend on the provider:
  - *Radar & precipitation type:* rain intensity wherever radar exists, plus Germany's DWD **HymecNG precipitation-type** overlay (distinguishing rain, drizzle, freezing rain, sleet, snow and hail for past and current radar slots).
  - *Model forecasts & animated wind flow:* DWD GeoServer **ICON** (Germany) and ECCC GeoMet **HRDPS** (Canada) WMS forecast layers (temperature, wind, precipitation) plus the DWD Meteosat satellite composite and the Himawari-9 infrared image for Japan (NASA GIBS), sharing one unified radar-to-model timeline slider with verified legends; in Germany (DWD ICON) and Canada (ECCC HRDPS), an animated **Wind flow** particle overlay streams 10 m winds from WCS grids across the map.
  - *Thunderstorms & storm monitor:* thunderstorm cells with **motion direction arrows**, thunderstorm clusters with **historical tracks**, lightning forecast areas and an interactive **Storm monitor** (Linux & Android, sorted by severity and distance with lightning rate, hail indicator and tap-to-focus) in Germany; recent lightning strikes in Denmark/Greenland and Finland.
  - *Weather & road-weather stations:* viewport-clustered **weather station markers** across wired national providers with tap-for-details popovers/sheets, plus Germany's **Road weather** layer (DWD SWSMOS) showing ice/surface-risk markers and 24-hour road-surface forecasts (road temperature, air temperature, dew point, precipitation and surface type).
  - A playbar, time slider, autoplay and intensity legend appear with radar or timed model layers, including the configurable radar area (100 km, 150 km, 200 km or 500 km around the location; Sweden, Czechia and Slovenia always show their national composite and Italy a fixed window around the place). Rain/thunderstorm nowcasts in the Now card jump straight to the map where one exists.
- **Official warnings, civil-protection alerts, advisories & text reports:** each provider's own warning feed — DWD commune, coastal (North/Baltic Sea) and inland-lake warnings plus BBK/NINA civil-protection alerts (MoWaS/NINA, KATWARN, BIWAPP, LHP, police) in Germany, SMHI impact-based warnings plus Swedish VMA (Sveriges Radio/Krisinformation) in Sweden, NOAA/NWS CAP alerts including civil categories in the USA/Puerto Rico, ECCC alerts in Canada, GeoSphere ZAMG warnings in Austria, MET Norway MetAlerts and FMI CAP warnings in Finland/Norway, HKO `warningInfo` in Hong Kong, IMO CAP warnings with polygons, MeteoLux vigilance warnings and MeteoAlarm feeds across Denmark, Luxembourg, Czechia, Croatia, Slovenia, Belgium, Estonia (with `hoiatus.php`), Romania, Italy, Lithuania and the European fallback — with source and scope badges, affected area, validity, instructions, sender and all-clear detection. Active warnings sit directly below the Now card, highlighted with a red alert tint or a high-contrast banner; in coastal and alpine regions, contextual **official storm-surge and avalanche links** (matched offline against BSH gauges, SLF/EAWS avalanche regions and coastlines) open the relevant regional bulletins directly. Where the provider publishes one, a briefing row opens its text report: the regional DWD report (`VHDL01`) in Germany, the NWS Area Forecast Discussion in the USA/Puerto Rico, the ECCC Citypage forecast texts in Canada, Met Éireann's national text forecast in Ireland, MeteoLux in Luxembourg, HKO `flw` in Hong Kong, the Czech national report, ARSO regional forecast and Ilmateenistus `forecast.php` in Estonia. Warnings and reports can be copied or shared on Linux and Android.
- **16 configurable metric tiles with gauges and details:**
  - *Weather:* wind with compass and gusts, humidity with dew point and comfort range, pressure with a 3-hour trend and regional high/low classification, visibility, cloud cover, precipitation (1 h) and sunshine (1 h).
  - *Sun and moon:* sun times with a live horizon arc, day length, sunrise and sunset; moon phase and illumination (calculated locally for every place).
  - *Air quality:* European AQI with a five-band scale and individual pollutants (Open-Meteo / CAMS, with FMI SILAM in Finland and MET Norway in Norway; Open-Meteo also supplies the UV curve), and the UV index — official for Germany (DWD), Canada (ECCC), Luxembourg (MeteoLux), Hong Kong (HKO), Singapore (NEA), Croatia (DHMZ) and Estonia (Ilmateenistus), otherwise the Open-Meteo/CAMS hourly curve — with daily peak time.
  - *Health and hazards:* the DWD pollen index for eight pollen types with a personal allergy filter and three-day detail (Germany only; in Switzerland measured MeteoSwiss pollen concentrations for seven species with the same filter, in Sweden the Pollenrapporten daily levels, and in the rest of Europe the Open-Meteo / CAMS forecast for six species), DWD bioweather in Germany and DHMZ bioweather in Croatia, the fire danger index — DWD forest fire danger (WBI) and grassland fire danger (GLFI) in Germany, SMHI FWIF in Sweden (shown from level 3) and DHMZ in Croatia — the river level: PEGELONLINE in Germany (above the mean high-water mark), NOAA NWPS in the USA and Puerto Rico (active flood category), Environment Agency flood-monitoring in Great Britain and Vigicrues / Hub'Eau in France (official warning or elevated vigilance), and IMGW hydrological gauges in Poland (official warning threshold) — and the contextual **aurora** tile (NOAA SWPC OVATION probability / Kp × darkness × cloud cover; appears only when the combined score is at least 10 %, and is not fetched equatorward of 40° latitude, where aurora displays are practically impossible even during severe storms). Where a provider reports no cloud cover (Met Éireann, IMGW-PIB), the score assumes a clear sky and the detail view shows cloud cover as a dash. Tiles a provider does not supply are hidden, not shown empty.
  - Every tile opens a detail view with explanations, scale bands and sources. Tiles can be hidden, and up to four favourites can be pinned to the Now card.
- **Forecast confidence & climate context:** an opt-in **confidence band** shows the 10–90 % ensemble temperature range of the next three days (40 members from the Open-Meteo Ensemble API) as a shaded band behind the 48-hour temperature curve on Linux and Android; the switch lives under Settings → Forecast (Linux) or the General tab (Android). In Switzerland, MeteoSwiss's native 10 %/90 % daily precipitation quantiles appear as a precipitation range in the expandable day details without any extra request. The hero shows today's forecast mean compared with the **1991–2020 climate normal** for that calendar day (Open-Meteo archive); the 365-day table is fetched lazily once per place on a 0.1° grid and cached immutably.
- **Past weather look-back** where the provider serves history (the button is disabled in Sweden, Ireland, Luxembourg, Croatia, Slovenia, Estonia, Romania and Poland): in Germany, DWD station observations for any calendar day over the last five years or a single year since 2010, with expandable daily details; elsewhere the provider's own archive — SPARTACUS grids in Austria, climate-daily records in Canada, ClimateData in Denmark/Greenland, station archives in Finland, Meteo.lt station history in Lithuania, ČHMÚ daily history files, IMO AWS hourly history, RMI `aws_1day` history, and the Open-Meteo ERA5 archive for Norway, Hong Kong, Singapore, Italy, the USA/Puerto Rico and the fallback.
- **Saved places and offline cache:** automatic location (XDG Location Portal on Linux, Android `LocationManager` on Android and Wear OS, with an IP fallback) or OpenStreetMap Nominatim city search with an optional federal-state suffix in Germany (*Show state*). Up to ten saved places with live weather previews and a local JSON cache for offline starts. **Compare places** (Linux location popover, Android location sheet) shows the saved places side by side with current conditions and a five-day outlook (Wear OS is left out).
- **Background notifications**, each only where the provider supplies the data: weather warnings (with a minimum severity level, optionally also for saved places at least 2 km away with per-place category × severity filters), civil-protection alerts (Germany, Sweden, USA/Puerto Rico), rain in the next hour (Germany, Austria, Norway, Canada, Singapore, Czechia, Estonia, Japan), nearby thunderstorms (Germany, Denmark/Greenland, Finland), personal pollen load (Europe: DWD, MeteoSwiss, Pollenrapporten and Open-Meteo/CAMS) and aurora when the combined night-sky score reaches 40 % (throttled to one notification every 12 hours). Linux uses the XDG Background Portal; Android and Wear OS use `WorkManager`.
- **Design, languages and units:** a flat, weather-aware design with an optional window tint that follows the current weather, custom flat weather icons, light/dark/system themes and high-contrast support. The UI is available in **9 languages** — Deutsch, English, Español, Français, Svenska, Norsk (Bokmål), Dansk, Suomi, Polski — with embedded translations. Provider-published texts follow the UI where the service offers a choice: ECCC Citypage texts and alerts switch between English and French (French UI), FMI warnings use the Finnish CAP feed (Finnish UI, English otherwise), GeoSphere warnings are German for the German UI and English otherwise, MeteoLux follows the app language, IMGW warnings are Polish and Met Éireann texts English; MeteoSwiss's numerical products carry no text and its MeteoAlarm warnings are English. Units are configurable (`°C/°F/K`, `km/h–m/s–mph–kn–Bft`, `hPa/mmHg/inHg`, `mm/in`, `m/km`) and the 12/24-hour clock follows the system.

</details>

<details>
<summary><strong>Usage notes &amp; Linux keyboard shortcuts</strong></summary>

- **Availability follows the place:** radar, warnings, history and the country-specific tiles appear only where the active provider supplies them (see the availability table above). Unsupported sections are hidden automatically rather than shown empty.
- **Settings** are grouped into **General**, **Tiles** and **Notifications**. Under **Tiles**, each dashboard card can be shown or hidden and pinned to the Now card; up to four pinned cards fit, and a fifth replaces the oldest. The opt-in **Confidence band** switch is in **General → Forecast** (Android: General tab); the aurora notification switch sits with the other notification switches.
- **Weather background** can be disabled under **Settings → General → Appearance** if you prefer a neutral window.
- **Weather map:** toggle the layers the provider supplies (rain, precipitation type, animated wind flow, WMS forecast models, thunderstorms/lightning, warning polygons, weather stations and road weather where available) directly on the map. The playbar steps through the radar frames and — when a timed model layer is active — seamlessly continues into the model forecast timeline; dragging the slider pauses playback.
- **Keyboard (Linux):** `Ctrl+L` chooses a location, `Ctrl+,` opens Settings, `Ctrl+R` or `F5` refreshes, and `Space` starts or pauses the radar loop.

</details>

## Data sources

No API keys are required. Each place is served by its national service; the in-app source list names only the sources actually used for the place on screen.

<details>
<summary><strong>National and regional providers (30 services)</strong></summary>

- **Germany:** [Deutscher Wetterdienst (DWD)](https://www.dwd.de) — weather, commune/coastal/inland-lake warnings, radar, HymecNG precipitation-type radar, thunderstorm cells/clusters/tracks & lightning, SWSMOS road weather, pollen, bioweather, UV index, forest (WBI) & grassland (GLFI) fire danger and text reports via [Bright Sky](https://brightsky.dev), [DWD Open Data](https://opendata.dwd.de) & [DWD GeoServer](https://maps.dwd.de) (satellite composite, ICON WMS forecast layers & WCS wind-flow grids); river levels from [PEGELONLINE](https://www.pegelonline.wsv.de) (WSV, DL-DE-Zero-2.0); civil-protection alerts from [BBK / warnung.bund.de](https://warnung.bund.de) (MoWaS/NINA, KATWARN, BIWAPP, LHP, police)
- **Austria:** [GeoSphere Austria](https://data.hub.geosphere.at) (CC BY 4.0) — TAWES stations, AROME forecasts, INCA nowcast, ZAMG warnings, SPARTACUS history
- **Sweden:** [SMHI](https://opendata.smhi.se) (CC BY 4.0) — SNOW1g forecasts, METOBS stations, IBWW warnings, national radar composite, FWIF fire danger; Swedish pollen via [Pollenrapporten / NRM](https://api.pollenrapporten.se) (CC BY-SA 4.0); Swedish VMA civil alerts via [Sveriges Radio](https://vmaapi.sr.se) / Krisinformation.se
- **Norway (incl. Svalbard):** [MET Norway](https://api.met.no) (CC BY 4.0) — Locationforecast, Nowcast API, MetAlerts, `airqualityforecast/0.1` (Open-Meteo/CAMS fallback); ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0)
- **Denmark, Faroe Islands & Greenland:** [DMI](https://opendataapi.dmi.dk) (CC BY 4.0) — HARMONIE forecasts, MetObs stations and lightning, ClimateData history; Denmark warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Finland:** [FMI](https://opendata.fmi.fi) (CC BY 4.0) — HARMONIE/ECMWF forecasts, WFS station observations and lightning, SILAM air-quality forecast (Open-Meteo/CAMS fallback), CAP warnings
- **Ireland:** [Met Éireann](https://www.met.ie) Open Data (custom open licence, attribution required) — HARMONIE/ECMWF point forecast, present weather observations, county warnings and national text forecast; county polygons from [geoBoundaries](https://www.geoboundaries.org) (Ordnance Survey Ireland, CC BY 4.0)
- **Poland:** [IMGW-PIB](https://danepubliczne.imgw.pl) open data (public sector information, attribution required) — Synop station observations, meteorological warnings and hydrological gauges; forecast from [Open-Meteo](https://open-meteo.com) (CC BY 4.0); voivodeship polygons from geoBoundaries (OpenStreetMap, ODbL)
- **Lithuania:** [LHMT / Meteo.lt](https://www.meteo.lt) (CC BY-SA 4.0) — place forecasts, automatic station observations and station history; warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Luxembourg:** [MeteoLux / ANA](https://metapi.ana.lu) (CC0) — metapp forecast, HVD station observations, MeteoLux text report and official UV index; warnings via MeteoLux vigilance and [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Hong Kong:** [Hong Kong Observatory](https://data.gov.hk) (DATA.GOV.HK) — `rhrread` current conditions and UV, 9-day `fnd` outlook, `flw` text forecast and `warningInfo`; hourly forecast and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0)
- **Singapore:** [NEA / MSS](https://data.gov.sg) (Singapore Open Data Licence) — station readings, 2-hour area forecast, weather-radar images (Beta), official UV index and four-day outlook; hourly chart, days 5–10 and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0)
- **Czechia:** [ČHMÚ](https://opendata.chmi.cz) (CC BY 4.0) — station metadata and 10-minute observations, daily history, PseudoCAPPI radar frames and forecast TAR, national text report; hourly forecast via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Croatia:** [DHMZ](https://meteo.hr) (Open Licence Croatia) — station observations, 7-day forecast, official UV index, forest fire danger and bioweather; fallback forecast via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Slovenia:** [ARSO](https://meteo.arso.gov.si) (CC BY 4.0) — station observations, national and regional forecasts/text reports, SRD-3 radar composite; hourly chart and day 6–10 extension via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Iceland:** [Veðurstofa Íslands / IMO](https://www.vedur.is) (CC BY 4.0) — xmlweather.vedur.is hourly forecasts, stations, 10-minute/hourly observations and hourly history, active CAP warnings with polygons
- **Belgium:** [RMI / KMI Belgium](https://opendata.meteo.be) (CC BY 4.0) — AWS stations, 10-minute current values and daily `aws_1day` history; forecast via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Estonia:** [Estonian Environment Agency (Ilmateenistus)](https://www.ilmateenistus.ee) (CC BY 4.0) — observations, `forecast.php` text report, official UV from observations, radar composite/nowcast WMS (GeoServer) and `hoiatus.php` warnings; forecast via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); MeteoAlarm warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Romania:** [Administrația Națională de Meteorologie (ANM)](https://www.meteoromania.ro) (CC BY 4.0) — `starea-vremii` station observations; forecast via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Italy, San Marino & Vatican:** [Protezione Civile — Radar-DPC](https://radar.protezionecivile.it) (CC BY-SA 4.0) — SRI precipitation radar composite via WMS; [Servizio Meteo AM](https://www.meteoam.it/it/condizioni-utilizzo) — station observations and 5-day hourly forecasts (Open-Meteo fallback; commercial value-added services require an agreement with Difesa Servizi SpA); ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Japan:** [Japan Meteorological Agency](https://www.jma.go.jp) (Public Data License 1.0, 出典：気象庁) — precipitation nowcast tiles (`hrpns`), AMeDAS station observations, 7-day daily forecasts, overview text and warnings; hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); Himawari-9 Band 13 infrared satellite imagery via [NASA GIBS](https://nasa-gibs.github.io/gibs-api-docs/) (NASA Earthdata open data)
- **Portugal:** [IPMA](https://api.ipma.pt) (non-commercial reuse with attribution; commercial forks must replace or disable this endpoint) — 5-day daily forecasts and station observations (Open-Meteo fills days 6–10); hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Latvia:** [LVĢMC / data.gov.lv](https://data.gov.lv) (CC0-1.0) — station observations and per-city daily forecasts via CKAN Datastore; hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Indonesia:** [BMKG (Data Terbuka)](https://data.bmkg.go.id) (attribution required) — 3-day city forecasts and CAP v1.2 warnings with polygons via the BMKG RSS/CAP feed; days 4–10 and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0)
- **Israel:** [Israel Meteorological Service (IMS)](https://ims.gov.il/en/termOfuse) — daily city forecasts (`CurrentDataXML`) with Open-Meteo completing days 5–7; hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Hungary:** [Hungarian Meteorological Service (HungaroMet)](https://odp.met.hu) (CC BY 4.0) — PseudoCAPPI reflectivity composites (NetCDF-3); forecast, hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **Netherlands:** [KNMI](https://www.knmi.nl) (CC BY 4.0) — radar reflectivity composites via the anonymous WMS (shared quota, 1 request/second per IP); forecast, hourly chart and ERA5 history via [Open-Meteo](https://open-meteo.com) (CC BY 4.0); warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0)
- **USA & Puerto Rico:** [NOAA / National Weather Service](https://api.weather.gov) — point/grid forecasts, station observations, CAP alerts (incl. civil categories), Area Forecast Discussions, RIDGE2 radar; river levels from [NOAA NWPS](https://water.noaa.gov) (public domain); past weather via the [Open-Meteo](https://open-meteo.com) ERA5 archive
- **Canada:** [Environment and Climate Change Canada](https://api.weather.gc.ca) — Citypage weather (current, hourly, 7-day periods, forecast texts, official UV index), weather alerts with polygons, climate-daily history, GeoMet radar & HRDPS forecast model layers
- **Switzerland:** [MeteoSwiss Open Data](https://www.meteoswiss.admin.ch) (Open Data, source must be cited) — localised 9-day point forecast with native precipitation quantiles, SwissMetNet 10-minute stations and daily history, pollen station measurements; warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0); hourly forecast from [Open-Meteo](https://open-meteo.com) (CC BY 4.0, MeteoSwiss ICON-CH1 model)

</details>

<details>
<summary><strong>African CAP v1.2 warning services (25 national meteorological services)</strong></summary>

- **Algeria:** Office National de la Météorologie (ONM) — CAP v1.2 Atom feed (CC BY 4.0): https://ametvigilance.meteo.dz/rss/rss_meteo_dz.xml
- **Benin:** Agence Nationale de la Météorologie (METEO-BENIN) — CAP v1.2 RSS (public domain): https://www.meteobenin.bj/api/cap/rss.xml
- **Burkina Faso:** Agence Nationale de la Météorologie (ANAM) — CAP v1.2 RSS (public domain): https://meteoburkina.bf/api/cap/rss.xml
- **Burundi:** Institut Géographique du Burundi (IGEBU) — CAP v1.2 RSS (public domain): https://www.igebu.bi/api/cap/rss.xml
- **Chad:** Agence Nationale de la Météorologie (ANAM Tchad) — CAP v1.2 RSS (public domain): https://www.meteotchad.org/api/cap/rss.xml
- **DR Congo:** Agence Nationale de la Météorologie et de Télédétection par Satellite (METTELSAT) — CAP v1.2 RSS (public domain): https://meteordcongo.cd/api/cap/rss.xml
- **Djibouti:** Agence Nationale de la Météorologie de Djibouti (ANM) — CAP v1.2 RSS (public domain): https://meteodjibouti.dj/api/cap/rss.xml
- **Ethiopia:** Ethiopian Meteorological Institute (EMI) — CAP v1.2 RSS (public domain): https://www.ethiomet.gov.et/api/cap/rss.xml
- **Gambia:** Department of Water Resources — CAP v1.2 RSS (public domain): https://meteogambia.gm/api/cap/rss.xml
- **Ghana:** Ghana Meteorological Agency (GMet) — CAP v1.2 RSS (public domain): https://www.meteo.gov.gh/api/cap/rss.xml
- **Guinea:** Agence Nationale de la Météorologie — CAP v1.2 RSS (public domain): https://anmeteo.gov.gn/api/cap/rss.xml
- **Guinea-Bissau:** Instituto Nacional de Meteorologia da Guiné-Bissau — CAP v1.2 RSS (public domain): https://meteoguinebissau.gw/api/cap/rss.xml
- **Kenya:** Kenya Meteorological Department (KMD) — CAP v1.2 RSS (public domain): https://meteo.go.ke/api/cap/rss.xml
- **Comoros:** Direction de la Météorologie Nationale — CAP v1.2 RSS (public domain): https://meteocomores.km/api/cap/rss.xml
- **Liberia:** Liberia Meteorological Service (LMS) — CAP v1.2 RSS (public domain): https://meteoliberia.com/api/cap/rss.xml
- **Mali:** Agence Nationale de la Météorologie du Mali (MALI-METEO) — CAP v1.2 RSS (public domain): https://malimeteo.ml/api/cap/rss.xml
- **Mauritania:** Office National de la Météorologie — CAP v1.2 RSS (public domain): https://meteomauritanie.mr/api/cap/rss.xml
- **Seychelles:** Seychelles Meteorological Authority (SMA) — CAP v1.2 RSS (public domain): https://www.meteo.sc/api/cap/rss.xml
- **Sierra Leone:** Sierra Leone Meteorological Agency (SLMet) — CAP v1.2 RSS (public domain): https://slmet.gov.sl/api/cap/rss.xml
- **Somalia:** Somalia National Meteorological Agency (SNMA) — CAP v1.2 RSS (public domain): https://meteosomalia.so/api/cap/rss.xml
- **South Sudan:** South Sudan Meteorological Services (SSMS) — CAP v1.2 RSS (public domain): https://meteosouthsudan.com.ss/api/cap/rss.xml
- **Sudan:** Sudan Meteorological Authority (SMA) — CAP v1.2 RSS (public domain): https://meteosudan.sd/api/cap/rss.xml
- **Togo:** Agence Nationale de la Météorologie du Togo (ANAMET) — CAP v1.2 RSS (public domain): https://meteotogo.tg/api/cap/rss.xml
- **Zambia:** Zambia Meteorological Department (ZMD) — CAP v1.2 RSS (public domain): https://zmd.gov.zm/api/cap/rss.xml
- **Zimbabwe:** Meteorological Services Department (MSD) — CAP v1.2 RSS (public domain): https://www.weatherzw.org.zw/api/cap/rss.xml

For all 25 countries forecasts, hourly charts and ERA5 past weather come from [Open-Meteo](https://open-meteo.com) (CC BY 4.0) and are credited separately.

</details>

<details>
<summary><strong>Fallback, shared data, maps &amp; borders</strong></summary>

#### Fallback and shared data

- **Everywhere else:** [Open-Meteo](https://open-meteo.com) (CC BY 4.0) forecasts and ERA5 past weather; European warnings via [MeteoAlarm](https://meteoalarm.org) (CC BY 4.0, EUMETNET members); in the 25 African CAP-feed countries, Open-Meteo forecasts and ERA5 past weather are paired with the national CAP v1.2 warning feeds listed above; river levels in Great Britain from the [Environment Agency](https://environment.data.gov.uk/flood-monitoring) (OGL v3) and in France from [Vigicrues / Hub'Eau](https://www.vigicrues.gouv.fr) (Licence Ouverte). Open-Meteo also fills days 4–10 for Austria, Denmark and Greenland and days 6–10 for Slovenia where the national horizon is short (on by default, switchable in Settings)
- **Air quality, pollen, pressure, ensemble & normals:** [Open-Meteo](https://open-meteo.com) (CAMS & DWD ICON, CC BY 4.0) — global air-quality fallback (after FMI SILAM in Finland and MET Norway in Norway) and European pollen fallback (after DWD in Germany, MeteoSwiss in Switzerland and Pollenrapporten / NRM in Sweden); **forecast confidence band** from the Open-Meteo [Ensemble API](https://ensemble-api.open-meteo.com) (ICON seamless, 40 members, 10–90 % percentiles computed locally) and **1991–2020 climate normals** from the Open-Meteo [Archive API](https://archive-api.open-meteo.com) (daily mean temperature, 1991–2020); sun & moon times are calculated locally from the date and coordinates (NOAA solar formulas and Meeus lunar formulas)
- **Aurora:** [NOAA Space Weather Prediction Center](https://www.swpc.noaa.gov) (public domain) — OVATION aurora probability grid and 3-day planetary Kp forecast

#### Maps, search, borders and location

- **Vector map tiles (radar regions):** [OpenFreeMap](https://openfreemap.org), [OpenMapTiles](https://openmaptiles.org) & [OpenStreetMap](https://www.openstreetmap.org/copyright)
- **City search:** [Nominatim](https://nominatim.org)
- **Country borders for provider resolution:** [Natural Earth](https://www.naturalearthdata.com) (public domain), with Switzerland from [swisstopo](https://www.swisstopo.admin.ch), Ireland from geoBoundaries (Ordnance Survey Ireland, CC BY 4.0), Poland from geoBoundaries (OpenStreetMap, ODbL), Luxembourg, Lithuania, Hong Kong, Singapore, Slovenia, Czechia, Croatia, Iceland, Belgium, Estonia, Romania and Italy from geoBoundaries / OpenStreetMap (ODbL), the 25 African CAP warning countries, Japan, Hungary and the Netherlands from Natural Earth 1:50m (1:10m for Comoros and Seychelles)
- **Warning region outlines:** [MeteoAlarm](https://meteoalarm.org) geocodes (CC BY 4.0)
- **Advisory coverage data:** SLF warning regions (CC BY 4.0), [EAWS](https://www.avalanches.org) avalanche micro-regions (CC0), BSH WaterLevelForecast gauges (CC BY 4.0), and OpenStreetMap coastlines/country borders (ODbL)
- **IP location fallback:** [ipwho.is](https://ipwho.is)

</details>

## Use of AI and distribution

Regenschirm is a hobby project and was developed with AI assistance. Releases are distributed directly from this GitHub repository rather than through Flathub; both facts are reasons why the project will not land on Flathub for now.

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).
