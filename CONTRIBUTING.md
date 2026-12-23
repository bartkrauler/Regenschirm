# Contributing to Regenschirm

Thanks for your interest in contributing to Regenschirm! Bug reports, translations, new weather providers, platform improvements, and code contributions are all welcome.

> **Language:** Please write all issues, feature requests, pull requests, commit messages, and code comments in **English** so everyone can follow along.

## Project Principles

Before proposing a feature or writing code, please keep these core principles in mind:

- **Zero API keys & open data:** All weather, warning, radar, and map sources must work out of the box without personal API keys, user accounts, or paywalls.
- **Strictly FOSS:** No telemetry, tracking, ads, or proprietary SDKs/dependencies (important for distributions such as Flathub and F-Droid).
- **Shared core, thin frontends:** Weather provider logic, API parsing, unit conversions, and data normalization belong in the shared Rust core — frontends should focus on native UI and platform integration.
- **Native UX per platform:** Each frontend should feel at home on its target platform (e.g., [GNOME HIG](https://developer.gnome.org/hig/) and libadwaita on Linux desktop, native Android / Wear OS conventions on mobile and wearables).

## Ways to Contribute

### Reporting Bugs
Before opening a new issue, please check if the problem has already been reported. Helpful bug reports include:
- **Platform & version** (e.g., Linux Flatpak, GNOME Shell extension, Android, Wear OS) and **installation source**
- **OS / environment** (distribution & GNOME version, Android/Wear OS version, device)
- **Location & weather provider** affected, if relevant to forecasts, warnings, or radar
- **Steps to reproduce**, plus screenshots or logs if applicable

### Feature Requests
For larger features, architectural changes, new providers, or new platforms, please **open an issue first** to discuss the idea before investing significant time coding.

### Translations
UI translations can be improved or added via pull request (gettext files in `po/` for desktop, string resources for mobile platforms).

---

## Adding a New Weather Provider

Support for additional national or regional meteorological services is one of the most valuable ways to contribute.

### Provider Requirements
A new provider must meet all of the following criteria:
- **Public & zero-API-key:** Endpoints must be publicly accessible without personal API keys, OAuth tokens, registration, or paywalls.
- **No fragile scraping:** Prefer official APIs, GeoServer/WMS/WFS feeds, or documented open-data endpoints — no scraping behind bot protection.
- **Clear open license:** Data terms must allow open-source use and redistribution with attribution (e.g., CC BY 4.0, public domain, or equivalent national open-data licenses).
- **Graceful scope:** A provider does not need to cover every feature (forecasts, warnings, radar, pollen, air quality). Partial coverage is fine as long as unsupported capabilities degrade cleanly.

### Step-by-Step Guide
1. **Open a provider proposal issue first** covering:
   - Country/region and official data source
   - Documentation links and example endpoints
   - Available data types (current weather, hourly/daily forecast, warnings, radar, etc.)
   - License and required attribution text
2. **Implement the provider in the Rust core** using the existing provider interface and normalized data models. Keep all provider logic platform-agnostic.
3. **Handle missing data and errors defensively** — normalize units, respect rate limits/caching, and ensure partial API failures do not break the rest of the forecast.
4. **Add offline unit tests with fixtures:** Save real, minimal API responses as test fixtures (e.g., in `tests/fixtures/`) so parsing is tested deterministically without live network calls in CI.
5. **Document attribution:** Add the required data source credit and license notice to the `README.md` and the in-app attribution list.

---

## Contributing to Platforms & Adding New Frontends

You do **not** need to build or know every platform in the repository to contribute. Focus on the component you are changing.

### Working on an Existing Platform
- **Keep business logic in Rust:** Avoid duplicating API calls, forecasting logic, or caching in platform-specific code. Expose what you need from the core instead.
- **Respect platform packaging rules:**
  - *Linux Desktop (GTK4/libadwaita):* Changes must work inside the Flatpak sandbox (use XDG Portals for location/background notifications).
  - *GNOME Shell Extension:* Follow GNOME Shell extension review guidelines and keep background work lightweight.
  - *Android & Wear OS:* Keep dependencies 100% FOSS (no Google Play Services or proprietary blobs) so F-Droid builds stay clean; optimize Wear OS views for glanceability and battery life.
- **Test on target:** Verify UI changes visually on the actual platform (or emulator) and include screenshots in your PR.

### Proposing a New Platform or Frontend
Interested in bringing Regenschirm to another platform (such as Web/WASM, Home Assistant, another desktop environment, or another mobile OS)? Please **open an issue first** to align on:
- **Core integration:** New frontends should consume the shared Rust core (e.g., via Rust crate, FFI/UniFFI, PyO3, or WebAssembly) rather than reimplementing weather clients.
- **FOSS & distribution plan:** How the platform will be built, packaged, and distributed without proprietary lock-in or ads.
- **Maintenance expectations:** Whether the target starts as experimental or community-maintained, and what CI checks are needed so changes in the core don't silently break it.

---

## Development & Local Checks

See the [README](README.md) for platform-specific setup and build instructions.

Before opening a pull request, run the checks for the areas you modified:

```bash
# Rust core / desktop
cargo fmt --check
cargo clippy --all-targets
cargo test
```

If you modified a frontend, manifest, or extension, also verify that the corresponding target builds and runs locally (e.g., Flatpak build on Linux, Gradle build/lint on Android/Wear OS).

### Dependencies
Please discuss adding new third-party dependencies in an issue beforehand. Remember that offline and reproducible build environments (such as Flatpak via `cargo-sources.json` or F-Droid builds) require FOSS-compatible, pinned dependencies. If you're unsure how to regenerate offline source manifests, just note it in your pull request.

## Pull Request Guidelines

1. Fork the repository and create a branch from `main`.
2. Keep pull requests focused on **one fix, provider, or feature** at a time. Avoid mixing unrelated refactors or formatting changes into functional PRs.
3. Write clear, descriptive commit messages in English (Conventional Commits like `feat:`, `fix:`, `docs:`, `ci:` are encouraged).
4. For UI changes, include **before/after screenshots** (or a short recording for animations/radar changes).
5. Open a pull request against `main` explaining *what* changed and *why*.

## AI-Assisted Contributions

Regenschirm itself is developed with AI assistance, so using AI tools is welcome. That said, please review the diff yourself, build and test your changes locally, and be ready to explain what the code does and why. Unreviewed, untested drive-by PRs may be closed without a detailed review.

## Code of Conduct & License

Please be respectful, patient, and constructive — Regenschirm is maintained in spare time.

By contributing to this repository, you agree that your contributions will be licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**, as specified in the [LICENSE](LICENSE) file.
