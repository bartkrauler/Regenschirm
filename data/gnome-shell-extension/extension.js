/* Regenschirm GNOME Shell Extension
 *
 * Replaces GNOME Shell's built-in WeatherSection in the notification center
 * with an independent Regenschirm widget backed by DWD (Bright Sky),
 * Open-Meteo and sunrise-sunset.org.
 */

import Clutter from 'gi://Clutter';
import Geoclue from 'gi://Geoclue';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import Soup from 'gi://Soup';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import * as Logic from './weatherLogic.js';

try {
    Gio._promisify(Soup.Session.prototype, 'send_async');
} catch {
    // Already promisified by GNOME Shell.
}
try {
    Gio._promisify(Gio.InputStream.prototype, 'read_bytes_async');
} catch {
    // Already promisified by GNOME Shell.
}
try {
    Gio._promisify(Geoclue.Simple, 'new');
} catch {
    // Already promisified by GNOME Shell.
}

const APP_DESKTOP_ID = 'io.github.bartkrauler.Regenschirm.desktop';
const USER_AGENT = 'Regenschirm-Shell/1 (+https://github.com/bartkrauler/Regenschirm)';

const TTL_SHORT_MS = 10 * 60 * 1000;   // current, alerts, radar, storms
const TTL_HOURLY_MS = 30 * 60 * 1000;  // 24h hourly forecast
const TTL_AIR_MS = 60 * 60 * 1000;     // UV & AQI
const TTL_DWD_IDX_MS = 3 * 60 * 60 * 1000; // DWD uvi.json & pollen s31fg.json
const TTL_SUN_MS = 6 * 60 * 60 * 1000; // sunrise/sunset
const NOWCAST_MAX_AGE_MS = 30 * 60 * 1000;
const MAX_RESPONSE_BYTES = 10 * 1024 * 1024;

function configCandidates() {
    const home = GLib.get_home_dir();
    const flatpak = GLib.build_filenamev([
        home, '.var', 'app', 'io.github.bartkrauler.Regenschirm',
        'cache', 'regenschirm', 'widget-config.json',
    ]);
    const native = GLib.build_filenamev([
        GLib.get_user_cache_dir(), 'regenschirm', 'widget-config.json',
    ]);
    return flatpak === native ? [flatpak] : [flatpak, native];
}

function readLatestConfig() {
    let best = null;
    let bestMtime = -1;
    let bestUsec = -1;

    for (const path of configCandidates()) {
        const file = Gio.File.new_for_path(path);
        try {
            const info = file.query_info(
                `${Gio.FILE_ATTRIBUTE_TIME_MODIFIED},${Gio.FILE_ATTRIBUTE_TIME_MODIFIED_USEC}`,
                Gio.FileQueryInfoFlags.NONE,
                null
            );
            const mtime = info.get_attribute_uint64(Gio.FILE_ATTRIBUTE_TIME_MODIFIED);
            const usec = info.get_attribute_uint32(Gio.FILE_ATTRIBUTE_TIME_MODIFIED_USEC);
            if (mtime < bestMtime || (mtime === bestMtime && usec <= bestUsec))
                continue;
            const [ok, bytes] = file.load_contents(null);
            if (!ok)
                continue;
            const text = new TextDecoder().decode(bytes);
            const parsed = JSON.parse(text);
            if (parsed && typeof parsed === 'object') {
                best = parsed;
                bestMtime = mtime;
                bestUsec = usec;
            }
        } catch {
            // File does not exist yet or is being updated.
        }
    }
    return best;
}

function localTimeZoneId() {
    const id = GLib.TimeZone.new_local().get_identifier();
    return id && id.length > 0 ? id : 'Etc/UTC';
}

function toLocalIso(date) {
    const pad = n => String(n).padStart(2, '0');
    const tzMin = -date.getTimezoneOffset();
    const sign = tzMin >= 0 ? '+' : '-';
    const abs = Math.abs(tzMin);
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}` +
        `T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}` +
        `${sign}${pad(Math.floor(abs / 60))}:${pad(abs % 60)}`;
}

function sameLocalDate(aMs, bMs) {
    const a = new Date(aMs);
    const b = new Date(bMs);
    return a.getFullYear() === b.getFullYear() &&
        a.getMonth() === b.getMonth() &&
        a.getDate() === b.getDate();
}

function validCoords(lat, lon, allowOrigin = false) {
    return typeof lat === 'number' && typeof lon === 'number' &&
        !Number.isNaN(lat) && !Number.isNaN(lon) &&
        lat >= -90 && lat <= 90 && lon >= -180 && lon <= 180 &&
        (allowOrigin || lat !== 0 || lon !== 0);
}

const RegenschirmSection = GObject.registerClass(
class RegenschirmSection extends St.Button {
    _init(extensionPath) {
        super._init({
            style_class: 'weather-button regenschirm-widget',
            can_focus: true,
            x_expand: true,
        });

        this._iconDir = GLib.build_filenamev([extensionPath, 'icons']);
        this._iconCache = new Map();
        this._bgClass = null;
        this._destroyed = false;
        this._fetchGen = 0;
        this._cancellable = new Gio.Cancellable();
        this._session = new Soup.Session({
            user_agent: USER_AGENT,
            timeout: 15,
        });

        this._config = readLatestConfig() ?? {};
        this._location = null; // {lat, lon, place, source}
        this._gclue = null;
        this._gclueSignalId = 0;
        this._gclueStarting = false;
        this._ipAttempted = false;
        this._monitors = [];
        this._reloadTimerId = 0;
        this._refreshTimerId = 0;

        this._data = {
            current: null,
            weather: null,
            alerts: null,
            radar: null,
            storms: null,
            air: null,
            dwdUv: null,
            pollen: null,
            sun: null,
            tCurrent: 0,
            tWeather: 0,
            tAlerts: 0,
            tRadar: 0,
            tStorms: 0,
            tAir: 0,
            tDwdUv: 0,
            tPollen: 0,
            tSun: 0,
            loading: false,
        };

        this._locationSettings = null;
        this._locationSettingsId = 0;
        try {
            this._locationSettings = new Gio.Settings({schema_id: 'org.gnome.system.location'});
            this._locationSettingsId = this._locationSettings.connect(
                'changed::enabled',
                () => this._resolveLocation(true)
            );
        } catch {
            // Optional on minimal setups.
        }

        this._buildUi();
        this._watchConfig();
        this._resolveLocation(false);
        this._render();
    }

    _buildUi() {
        this._box = new St.BoxLayout({
            style_class: 'weather-box regenschirm-box',
            orientation: Clutter.Orientation.VERTICAL,
            x_expand: true,
        });
        this.child = this._box;
        // 1. Header: location + timestamp
        const headerBox = new St.BoxLayout({
            style_class: 'weather-header-box',
            x_expand: true,
        });
        this._placeLabel = new St.Label({
            style_class: 'weather-header',
            x_align: Clutter.ActorAlign.START,
            x_expand: true,
        });
        this._placeLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this._stampLabel = new St.Label({
            style_class: 'weather-header location regenschirm-stamp',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });
        headerBox.add_child(this._placeLabel);
        headerBox.add_child(this._stampLabel);
        this._box.add_child(headerBox);
        this.label_actor = this._placeLabel;

        // Status fallback label (loading / error / no location)
        this._statusLabel = new St.Label({
            style_class: 'regenschirm-status',
            x_align: Clutter.ActorAlign.START,
            visible: false,
        });
        this._box.add_child(this._statusLabel);

        // 2. Hero row: icon + current temp/condition | 24h range + wind
        this._heroBox = new St.BoxLayout({
            style_class: 'regenschirm-hero',
            x_expand: true,
            visible: false,
        });
        this._heroIcon = this._icon('regenschirm-cloudy', 40);
        this._heroIcon.add_style_class_name('regenschirm-hero-icon');
        const heroLeft = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._heroTemp = new St.Label({
            style_class: 'regenschirm-hero-temp',
            x_align: Clutter.ActorAlign.START,
        });
        this._heroCond = new St.Label({
            style_class: 'regenschirm-dim',
            x_align: Clutter.ActorAlign.START,
        });
        this._heroCond.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        heroLeft.add_child(this._heroTemp);
        heroLeft.add_child(this._heroCond);

        const heroRight = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._rangeLabel = new St.Label({
            style_class: 'regenschirm-range',
            x_align: Clutter.ActorAlign.END,
        });
        this._windBox = new St.BoxLayout({
            style_class: 'regenschirm-wind-box',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._windIcon = this._themeIcon('weather-windy-symbolic', 14);
        this._windLabel = new St.Label({
            style_class: 'regenschirm-dim',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._windBox.add_child(this._windIcon);
        this._windBox.add_child(this._windLabel);
        heroRight.add_child(this._rangeLabel);
        heroRight.add_child(this._windBox);

        this._heroBox.add_child(this._heroIcon);
        this._heroBox.add_child(heroLeft);
        this._heroBox.add_child(heroRight);
        this._box.add_child(this._heroBox);

        // 3. Active DWD warning pill (hidden when no active alerts)
        this._alertBox = new St.BoxLayout({
            style_class: 'regenschirm-alert',
            x_expand: true,
            visible: false,
        });
        this._alertIcon = this._themeIcon('dialog-warning-symbolic', 14);
        this._alertIcon.add_style_class_name('regenschirm-alert-icon');
        this._alertLabel = new St.Label({
            style_class: 'regenschirm-alert-text',
            x_expand: true,
            x_align: Clutter.ActorAlign.START,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._alertLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this._alertExtra = new St.Label({
            style_class: 'regenschirm-alert-extra',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });
        this._alertBox.add_child(this._alertIcon);
        this._alertBox.add_child(this._alertLabel);
        this._alertBox.add_child(this._alertExtra);
        this._box.add_child(this._alertBox);

        // 3b. Thunderstorm / lightning nowcast pill (hidden unless active/approaching)
        this._stormBox = new St.BoxLayout({
            style_class: 'regenschirm-storm',
            x_expand: true,
            visible: false,
        });
        this._stormIcon = this._themeIcon('weather-storm-symbolic', 14);
        this._stormLabel = new St.Label({
            x_expand: true,
            x_align: Clutter.ActorAlign.START,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._stormLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this._stormBox.add_child(this._stormIcon);
        this._stormBox.add_child(this._stormLabel);
        this._box.add_child(this._stormBox);

        // 4. Radar nowcast line
        this._nowcastBox = new St.BoxLayout({
            style_class: 'regenschirm-nowcast',
            x_expand: true,
            visible: false,
        });
        this._nowcastIcon = this._themeIcon('weather-showers-symbolic', 14);
        this._nowcastIcon.add_style_class_name('regenschirm-nowcast-icon');
        this._nowcastLabel = new St.Label({
            style_class: 'regenschirm-nowcast-text',
            x_expand: true,
            x_align: Clutter.ActorAlign.START,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._nowcastLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this._nowcastBox.add_child(this._nowcastIcon);
        this._nowcastBox.add_child(this._nowcastLabel);
        this._box.add_child(this._nowcastBox);

        // 5. 5-hour forecast grid (time, icon, temp, precip probability)
        const layout = new Clutter.GridLayout({
            orientation: Clutter.Orientation.VERTICAL,
            column_homogeneous: true,
        });
        this._forecastGrid = new St.Widget({
            style_class: 'weather-grid regenschirm-grid',
            layout_manager: layout,
            x_expand: true,
            visible: false,
        });
        layout.hookup_style(this._forecastGrid);
        this._box.add_child(this._forecastGrid);

        // 6. Contextual footer: next sunrise/sunset + UV (if >= 3) / AQI (if > 40)
        this._metaBox = new St.BoxLayout({
            style_class: 'regenschirm-meta',
            x_expand: true,
            visible: false,
        });
        this._sunBox = new St.BoxLayout({
            style_class: 'regenschirm-sun-box',
            x_expand: true,
            x_align: Clutter.ActorAlign.START,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._sunIcon = this._themeIcon('daytime-sunset-symbolic', 14);
        this._sunLabel = new St.Label({
            style_class: 'regenschirm-dim',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._sunBox.add_child(this._sunIcon);
        this._sunBox.add_child(this._sunLabel);

        this._badgesBox = new St.BoxLayout({
            style_class: 'regenschirm-badges',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._metaBox.add_child(this._sunBox);
        this._metaBox.add_child(this._badgesBox);
        this._box.add_child(this._metaBox);
    }

    _fileIcon(name) {
        if (!this._iconCache.has(name)) {
            const file = Gio.File.new_for_path(
                GLib.build_filenamev([this._iconDir, `${name}.svg`])
            );
            this._iconCache.set(name, new Gio.FileIcon({file}));
        }
        return this._iconCache.get(name);
    }

    _icon(name, size) {
        return new St.Icon({
            gicon: this._fileIcon(name),
            icon_size: size,
            y_align: Clutter.ActorAlign.CENTER,
        });
    }

    // Theme icons for the monochrome status glyphs: librsvg in libst ignores
    // the stroke-only classes GTK uses in data/icons, so file icons would fill.
    _themeIcon(name, size) {
        return new St.Icon({
            icon_name: name,
            icon_size: size,
            y_align: Clutter.ActorAlign.CENTER,
        });
    }

    _setWeatherBackground(cls) {
        if (this._bgClass === cls)
            return;
        if (this._bgClass)
            this._box.remove_style_class_name(this._bgClass);
        this._bgClass = cls;
        if (cls)
            this._box.add_style_class_name(cls);
    }

    _watchConfig() {
        for (const path of configCandidates()) {
            try {
                const monitor = Gio.File.new_for_path(path).monitor_file(
                    Gio.FileMonitorFlags.NONE, null
                );
                monitor.connect('changed', () => this._scheduleConfigReload());
                this._monitors.push(monitor);
            } catch {
                // Parent directory may not exist yet; vfunc_map still re-reads config.
            }
        }
    }

    _scheduleConfigReload() {
        if (this._destroyed)
            return;
        if (this._reloadTimerId)
            GLib.source_remove(this._reloadTimerId);
        this._reloadTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 250, () => {
            this._reloadTimerId = 0;
            this._reloadConfig();
            return GLib.SOURCE_REMOVE;
        });
    }

    _reloadConfig() {
        if (this._destroyed)
            return;
        const prev = this._config;
        const next = readLatestConfig() ?? {};
        this._config = next;

        const locChanged = prev.location_mode !== next.location_mode ||
            prev.lat !== next.lat ||
            prev.lon !== next.lon ||
            prev.place !== next.place ||
            prev.show_state !== next.show_state;

        if (locChanged)
            this._resolveLocation(true);
        else {
            this._refreshIfStale();
            this._render();
        }
    }

    _startRefreshTimer() {
        if (this._refreshTimerId)
            return;
        // The calendar can stay open for hours; keep warnings, rain times and
        // the clock current without waiting for the next map/unmap cycle.
        this._refreshTimerId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 60, () => {
            if (this._destroyed)
                return GLib.SOURCE_REMOVE;
            this._refreshIfStale();
            this._render();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopRefreshTimer() {
        if (this._refreshTimerId) {
            GLib.source_remove(this._refreshTimerId);
            this._refreshTimerId = 0;
        }
    }

    vfunc_map() {
        super.vfunc_map();
        if (this._destroyed)
            return;
        this._reloadConfig();
        this._startRefreshTimer();
    }

    vfunc_unmap() {
        this._stopRefreshTimer();
        super.vfunc_unmap();
    }

    vfunc_clicked() {
        const app = Shell.AppSystem.get_default().lookup_app(APP_DESKTOP_ID);
        if (app)
            app.activate();
        Main.overview.hide();
        Main.panel.closeCalendar();
    }

    _stopClient(client) {
        if (!client)
            return;
        try {
            client.call_stop(null, (source, result) => {
                try {
                    source.call_stop_finish(result);
                } catch {
                    // Client already gone.
                }
            });
        } catch {
            // Client already gone.
        }
    }

    _stopGeoclue() {
        if (this._gclue) {
            if (this._gclueSignalId) {
                this._gclue.disconnect(this._gclueSignalId);
                this._gclueSignalId = 0;
            }
            // Disconnecting the signal is not enough: GeoClue keeps tracking
            // and the shell location indicator stays on until the client stops.
            this._stopClient(this._gclue.get_client());
        }
        this._gclue = null;
    }

    _resolveLocation(forceReset) {
        if (this._destroyed)
            return;
        const previousLocation = this._location;
        const mode = this._config.location_mode ?? 'auto';
        const cfgHasCoords = validCoords(this._config.lat, this._config.lon, mode === 'city');

        if (mode === 'city') {
            this._stopGeoclue();
            if (cfgHasCoords) {
                this._setLocation(
                    this._config.lat,
                    this._config.lon,
                    this._config.place || '',
                    'city'
                );
            } else {
                this._clearLocation();
            }
            return;
        }

        // Auto mode: seed immediately with last saved coordinates if available,
        // then refine via Geoclue (or IP fallback when Geoclue is unavailable).
        if (cfgHasCoords && (!this._location || forceReset || this._location.source === 'city')) {
            this._setLocation(
                this._config.lat,
                this._config.lon,
                this._config.place || '',
                'config'
            );
        }

        const geoAllowed = this._locationSettings
            ? this._locationSettings.get_boolean('enabled')
            : true;

        if (geoAllowed) {
            this._startGeoclue();
        } else {
            this._stopGeoclue();
            if (!this._location)
                this._tryIpLocation();
        }

        // The async GeoClue path (or a same-place config change) may not have
        // updated or rendered anything.
        if (this._location === previousLocation) {
            this._refreshIfStale();
            this._render();
        }
    }

    async _startGeoclue() {
        if (this._gclue) {
            if (!this._gclueSignalId) {
                this._gclueSignalId = this._gclue.connect(
                    'notify::location',
                    () => this._onGeoclueLocation()
                );
                this._onGeoclueLocation();
            }
            return;
        }
        if (this._gclueStarting)
            return;
        this._gclueStarting = true;

        try {
            const service = await Geoclue.Simple.new(
                'org.gnome.Shell',
                Geoclue.AccuracyLevel.CITY,
                this._cancellable
            );
            if (this._destroyed || (this._config.location_mode ?? 'auto') !== 'auto') {
                this._stopClient(service.get_client());
                return;
            }
            this._gclue = service;
            this._gclue.get_client().distance_threshold = 5000;
            if ((this._config.location_mode ?? 'auto') === 'auto') {
                this._gclueSignalId = this._gclue.connect(
                    'notify::location',
                    () => this._onGeoclueLocation()
                );
                this._onGeoclueLocation();
            }
        } catch {
            if (!this._destroyed && !this._location)
                this._tryIpLocation();
        } finally {
            this._gclueStarting = false;
        }
    }

    _onGeoclueLocation() {
        const loc = this._gclue?.location;
        if (!loc || !validCoords(loc.latitude, loc.longitude))
            return;
        // A moved fix must not keep the previous city's name; the next alerts
        // refresh fills the new DWD area name.
        this._setLocation(loc.latitude, loc.longitude, '', 'geoclue');
    }

    async _tryIpLocation() {
        if (this._destroyed || this._ipAttempted)
            return;
        this._ipAttempted = true;
        try {
            const r = await this._getJson('https://ipwho.is/', {}, this._fetchGen);
            if (this._destroyed)
                return;
            if (!r?.success || !validCoords(r.latitude, r.longitude)) {
                this._ipAttempted = false;
                this._render();
                return;
            }
            if (!this._location) {
                this._setLocation(r.latitude, r.longitude, r.city || '', 'ip');
            } else {
                this._ipAttempted = false;
            }
        } catch {
            this._ipAttempted = false;
            if (!this._destroyed)
                this._render();
        }
    }

    _clearLocation() {
        this._fetchGen++;
        this._location = null;
        this._resetData();
        this._render();
    }

    _resetData() {
        this._data = {
            current: null,
            weather: null,
            alerts: null,
            radar: null,
            storms: null,
            air: null,
            dwdUv: null,
            pollen: null,
            sun: null,
            tCurrent: 0,
            tWeather: 0,
            tAlerts: 0,
            tRadar: 0,
            tStorms: 0,
            tAir: 0,
            tDwdUv: 0,
            tPollen: 0,
            tSun: 0,
            loading: false,
        };
    }

    _setLocation(lat, lon, place, source) {
        const prev = this._location;
        const moved = !prev ||
            Math.abs(prev.lat - lat) > 0.01 ||
            Math.abs(prev.lon - lon) > 0.01;

        // A moved fix drops the old city name instead of mislabelling the new
        // weather; jitter within the threshold keeps the current name.
        this._location = {lat, lon, place: moved ? (place || '') : (place || prev?.place || ''), source};
        if (moved) {
            this._fetchGen++;
            this._resetData();
        } else if (place && place !== prev.place) {
            this._location.place = place;
        }
        this._refreshIfStale();
        this._render();
    }

    async _getJson(baseUrl, params, gen) {
        const query = Object.entries(params)
            .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
            .join('&');
        const url = query ? `${baseUrl}?${query}` : baseUrl;
        const msg = Soup.Message.new('GET', url);
        let stream = null;
        try {
            stream = await this._session.send_async(
                msg, GLib.PRIORITY_DEFAULT, this._cancellable
            );
            if (this._destroyed || gen !== this._fetchGen)
                return null;
            const status = msg.get_status();
            if (status === 404)
                return {__notFound: true};
            if (status < 200 || status >= 300)
                throw new Error(`HTTP ${status}`);

            const chunks = [];
            let total = 0;
            while (true) {
                const bytes = await stream.read_bytes_async(
                    64 * 1024, GLib.PRIORITY_DEFAULT, this._cancellable
                );
                const chunk = bytes.toArray();
                if (chunk.length === 0)
                    break;
                total += chunk.length;
                if (total > MAX_RESPONSE_BYTES)
                    throw new Error(`response exceeds ${MAX_RESPONSE_BYTES} bytes`);
                chunks.push(chunk);
            }
            if (this._destroyed || gen !== this._fetchGen)
                return null;

            const data = new Uint8Array(total);
            let offset = 0;
            for (const chunk of chunks) {
                data.set(chunk, offset);
                offset += chunk.length;
            }
            return JSON.parse(new TextDecoder().decode(data));
        } finally {
            if (stream) {
                try {
                    stream.close(null);
                } catch {
                    // Already closed or cancelled.
                }
            }
        }
    }

    _refreshIfStale() {
        if (this._destroyed)
            return;
        if (!this._location) {
            if ((this._config.location_mode ?? 'auto') === 'auto' &&
                !this._gclueStarting && !this._gclue)
                this._tryIpLocation();
            return;
        }
        if (this._data.loading)
            return;

        const now = Date.now();
        const {lat, lon} = this._location;
        const inGermany = lat >= 47.2 && lat <= 55.1 && lon >= 5.8 && lon <= 15.1;
        const inEurope = lat >= 30.0 && lat <= 69.0 && lon >= -16.0 && lon <= 36.0;
        const wantPollen = inGermany &&
            Array.isArray(this._config.pollen_filter) &&
            this._config.pollen_filter.length > 0;

        const needCurrent = now - this._data.tCurrent > TTL_SHORT_MS;
        const needWeather = now - this._data.tWeather > TTL_HOURLY_MS;
        const needAlerts = now - this._data.tAlerts > TTL_SHORT_MS;
        const needRadar = now - this._data.tRadar > TTL_SHORT_MS;
        const needStorms = inEurope && (now - this._data.tStorms > TTL_SHORT_MS);
        const needAir = now - this._data.tAir > TTL_AIR_MS;
        const needDwdUv = inGermany && (now - this._data.tDwdUv > TTL_DWD_IDX_MS);
        const needPollen = wantPollen && (now - this._data.tPollen > TTL_DWD_IDX_MS);
        const needSun = !this._data.tSun ||
            now - this._data.tSun > TTL_SUN_MS ||
            !sameLocalDate(this._data.tSun, now);

        if (!needCurrent && !needWeather && !needAlerts && !needRadar &&
            !needStorms && !needAir && !needDwdUv && !needPollen && !needSun)
            return;

        this._fetchAll({
            needCurrent, needWeather, needAlerts, needRadar,
            needStorms, needAir, needDwdUv, needPollen, needSun,
        });
    }

    async _fetchAll(needs) {
        const gen = this._fetchGen;
        const {lat, lon} = this._location;
        const tz = localTimeZoneId();
        const now = new Date();
        const nowMs = now.getTime();

        this._data.loading = true;
        if (!this._data.current && !this._data.weather)
            this._render();

        const hourStart = new Date(nowMs);
        hourStart.setMinutes(0, 0, 0);
        const weatherEnd = new Date(hourStart.getTime() + 26 * 60 * 60 * 1000);
        const radarStart = new Date(nowMs - 15 * 60 * 1000);
        const radarEnd = new Date(nowMs + 2 * 60 * 60 * 1000);

        const tasks = [];

        if (needs.needCurrent) {
            tasks.push(
                this._getJson('https://api.brightsky.dev/current_weather', {lat, lon, tz}, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            // No station here: respect the TTL instead of retrying
                            // this endpoint on every calendar open.
                            this._data.tCurrent = Date.now();
                            return;
                        }
                        if (!r.weather)
                            return;
                        this._data.current = r;
                        this._data.tCurrent = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tCurrent = Date.now() - TTL_SHORT_MS + 60_000;
                    })
            );
        }

        if (needs.needWeather) {
            tasks.push(
                this._getJson('https://api.brightsky.dev/weather', {
                    lat, lon, tz,
                    date: toLocalIso(hourStart),
                    last_date: toLocalIso(weatherEnd),
                }, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tWeather = Date.now();
                            return;
                        }
                        if (!Array.isArray(r.weather))
                            return;
                        this._data.weather = r;
                        this._data.tWeather = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tWeather = Date.now() - TTL_HOURLY_MS + 60_000;
                    })
            );
        }

        if (needs.needAlerts) {
            tasks.push(
                this._getJson('https://api.brightsky.dev/alerts', {lat, lon, tz}, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tAlerts = Date.now();
                            return;
                        }
                        const done = () => {
                            this._data.tAlerts = Date.now();
                            const apiPlace = r.location?.name;
                            if (apiPlace && this._location && this._location.source !== 'city') {
                                const state = r.location?.state;
                                this._location.place = this._config.show_state && state &&
                                    state.toLowerCase() !== apiPlace.toLowerCase()
                                    ? `${apiPlace}, ${state}`
                                    : apiPlace;
                            }
                        };
                        const ars = Logic.arsFromWarnCell(r.location?.warn_cell_id);
                        if (!ars) {
                            this._data.alerts = r;
                            done();
                            return;
                        }
                        // NINA/KATWARN for the same Warncell; a failing civil
                        // endpoint must never hide the DWD warnings.
                        return this._getJson(
                            `https://warnung.bund.de/api31/dashboard/${ars}.json`, {}, gen
                        ).then(items => {
                            if (gen !== this._fetchGen)
                                return;
                            const civil = Logic.civilAlertsFromDashboard(items);
                            this._data.alerts = {
                                ...r,
                                alerts: [...(r.alerts ?? []), ...civil],
                            };
                            done();
                        }).catch(() => {
                            if (gen !== this._fetchGen)
                                return;
                            this._data.alerts = r;
                            done();
                        });
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tAlerts = Date.now() - TTL_SHORT_MS + 60_000;
                    })
            );
        }

        if (needs.needRadar) {
            tasks.push(
                this._getJson('https://api.brightsky.dev/radar', {
                    lat, lon, tz,
                    distance: 1000,
                    format: 'compressed',
                    date: toLocalIso(radarStart),
                    last_date: toLocalIso(radarEnd),
                }, gen)
                    .then(r => {
                        if (!r)
                            return;
                        this._data.radar = r.__notFound ? null : r;
                        this._data.tRadar = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tRadar = Date.now() - TTL_SHORT_MS + 60_000;
                    })
            );
        }

        if (needs.needStorms) {
            const since = new Date(nowMs - 5 * 60 * 1000).toISOString().replace(/\.\d{3}Z$/, 'Z');
            const until = new Date(nowMs + 130 * 60 * 1000).toISOString().replace(/\.\d{3}Z$/, 'Z');
            const dlat = 0.15;
            const dlon = Math.min(2.0, 0.15 / Math.max(0.2, Math.abs(Math.cos(lat * Math.PI / 180))));
            const bbox = `${(lon - dlon).toFixed(4)},${(lat - dlat).toFixed(4)},${(lon + dlon).toFixed(4)},${(lat + dlat).toFixed(4)}`;
            const cql = `OBJECT_TYPE_ID = 2 AND VALID_DATE >= ${since} AND VALID_DATE <= ${until} AND BBOX(POLYGON_GEOOBJECT,${bbox},'EPSG:4326')`;
            tasks.push(
                this._getJson('https://maps.dwd.de/geoserver/dwd/wfs', {
                    service: 'WFS',
                    version: '2.0.0',
                    request: 'GetFeature',
                    typeNames: 'dwd:NCEW_EU',
                    outputFormat: 'application/json',
                    propertyName: 'POLYGON_GEOOBJECT,VALID_DATE,OBJECT_TYPE_ID',
                    count: 200,
                    CQL_FILTER: cql,
                }, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tStorms = Date.now();
                            return;
                        }
                        this._data.storms = r;
                        this._data.tStorms = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tStorms = Date.now() - TTL_SHORT_MS + 60_000;
                    })
            );
        }

        if (needs.needAir) {
            tasks.push(
                this._getJson('https://air-quality-api.open-meteo.com/v1/air-quality', {
                    latitude: lat,
                    longitude: lon,
                    current: 'european_aqi,uv_index',
                    hourly: 'uv_index',
                    forecast_days: 1,
                    timezone: 'auto',
                }, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tAir = Date.now();
                            return;
                        }
                        this._data.air = r;
                        this._data.tAir = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tAir = Date.now() - TTL_AIR_MS + 5 * 60_000;
                    })
            );
        }

        if (needs.needDwdUv) {
            tasks.push(
                this._getJson('https://opendata.dwd.de/climate_environment/health/alerts/uvi.json', {}, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tDwdUv = Date.now();
                            return;
                        }
                        this._data.dwdUv = r;
                        this._data.tDwdUv = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tDwdUv = Date.now() - TTL_DWD_IDX_MS + 10 * 60_000;
                    })
            );
        }

        if (needs.needPollen) {
            tasks.push(
                this._getJson('https://opendata.dwd.de/climate_environment/health/alerts/s31fg.json', {}, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tPollen = Date.now();
                            return;
                        }
                        this._data.pollen = r;
                        this._data.tPollen = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tPollen = Date.now() - TTL_DWD_IDX_MS + 10 * 60_000;
                    })
            );
        }

        if (needs.needSun) {
            tasks.push(
                this._getJson('https://api.sunrise-sunset.org/v2', {
                    lat, lng: lon, date: 'today',
                }, gen)
                    .then(r => {
                        if (!r)
                            return;
                        if (r.__notFound) {
                            this._data.tSun = Date.now();
                            return;
                        }
                        this._data.sun = r;
                        this._data.tSun = Date.now();
                    })
                    .catch(() => {
                        if (gen !== this._fetchGen)
                            return;
                        this._data.tSun = Date.now() - TTL_SUN_MS + 10 * 60_000;
                    })
            );
        }

        await Promise.allSettled(tasks);
        if (this._destroyed || gen !== this._fetchGen)
            return;

        this._data.loading = false;
        this._render();
    }

    _render() {
        if (this._destroyed)
            return;

        const de = Logic.isGerman(this._config);
        const tempUnit = this._config.unit_temperature ?? 'c';
        const windUnit = this._config.unit_wind ?? 'kmh';
        const nowMs = Date.now();

        this._placeLabel.text = this._location?.place || Logic.t('myLocation', de);

        const stampMs = this._data.current?.weather?.timestamp
            ? Date.parse(this._data.current.weather.timestamp)
            : NaN;
        this._stampLabel.text = !Number.isNaN(stampMs) ? Logic.formatClock(stampMs) : '';

        if (!this._location) {
            this._showStatus(Logic.t('noLocation', de));
            return;
        }

        if (!this._data.current && !this._data.weather) {
            this._showStatus(this._data.loading
                ? Logic.t('loading', de)
                : Logic.t('unavailable', de));
            return;
        }

        this._statusLabel.hide();

        const hourly = Logic.buildHourlyView(this._data.weather?.weather, nowMs);

        // Hero row
        const cur = this._data.current?.weather;
        if (cur) {
            this._heroIcon.gicon = this._fileIcon(Logic.weatherIcon(cur.icon));
            this._heroTemp.text = Logic.formatHeroTemp(cur.temperature, tempUnit, de);
            this._heroCond.text = Logic.conditionText(cur.condition, de);
            this._heroCond.visible = this._heroCond.text.length > 0;

            if (hourly.tmin !== null && hourly.tmax !== null) {
                this._rangeLabel.text =
                    `↑ ${Logic.formatShortTemp(hourly.tmax, tempUnit)}  ↓ ${Logic.formatShortTemp(hourly.tmin, tempUnit)}`;
                this._rangeLabel.show();
            } else {
                this._rangeLabel.hide();
            }

            const wind = Logic.formatWindSummary(
                cur.wind_speed_10, cur.wind_direction_10, cur.wind_gust_speed_10, windUnit, de
            );
            this._windLabel.text = wind;
            this._windBox.visible = wind.length > 0;
            this._heroBox.show();
        } else {
            this._heroBox.hide();
        }

        const bg = cur && this._config.weather_background !== false
            ? Logic.weatherBgClass(cur.icon)
            : null;
        this._setWeatherBackground(bg);

        // DWD + civil alert pill (only when active)
        const alert = Logic.pickTopAlert(this._data.alerts, nowMs, de);
        if (alert) {
            if (alert.civil)
                this.add_style_class_name('rs-civil-alert');
            else
                this.remove_style_class_name('rs-civil-alert');
            for (const sev of ['minor', 'moderate', 'severe', 'extreme'])
                this._alertBox.remove_style_class_name(`severity-${sev}`);
            this._alertBox.add_style_class_name(`severity-${alert.severity}`);
            this._alertLabel.text = alert.until
                ? `${alert.title} · ${alert.until}`
                : alert.title;
            if (alert.extraCount > 0) {
                this._alertExtra.text = `+${alert.extraCount}`;
                this._alertExtra.show();
            } else {
                this._alertExtra.hide();
            }
            this._alertBox.show();
        } else {
            this.remove_style_class_name('rs-civil-alert');
            this._alertBox.hide();
        }

        // Thunderstorm / lightning nowcast (hidden when stale or no storm)
        const stormsFresh = this._data.storms && (nowMs - this._data.tStorms < NOWCAST_MAX_AGE_MS);
        const stormText = stormsFresh
            ? Logic.formatStormNowcast(
                Logic.decodeStormNowcast(this._data.storms, this._location.lat, this._location.lon, nowMs),
                de
            )
            : null;
        if (stormText) {
            this._stormLabel.text = stormText;
            this._stormBox.show();
        } else {
            this._stormBox.hide();
        }

        // Radar nowcast (hidden when stale or outside DE coverage)
        const radarFresh = this._data.radar && (nowMs - this._data.tRadar < NOWCAST_MAX_AGE_MS);
        const nowcast = radarFresh
            ? Logic.formatNowcast(Logic.decodeRadarNowcast(this._data.radar, nowMs), de)
            : null;
        if (nowcast) {
            this._nowcastLabel.text = nowcast.text;
            if (nowcast.active) {
                this._nowcastBox.add_style_class_name('regenschirm-nowcast-rain');
                this._nowcastIcon.show();
            } else {
                this._nowcastBox.remove_style_class_name('regenschirm-nowcast-rain');
                this._nowcastIcon.hide();
            }
            this._nowcastBox.show();
        } else {
            this._nowcastBox.hide();
        }

        // 5-hour forecast grid
        this._forecastGrid.destroy_all_children();
        if (hourly.slots.length > 0) {
            const layout = this._forecastGrid.layout_manager;
            const anyProb = hourly.slots.some(s => s.precipProb !== null);
            hourly.slots.forEach((slot, col) => {
                const time = new St.Label({
                    style_class: 'weather-forecast-time',
                    text: slot.time,
                    x_align: Clutter.ActorAlign.CENTER,
                });
                const icon = this._icon(slot.icon, 22);
                icon.add_style_class_name('weather-forecast-icon');
                icon.x_align = Clutter.ActorAlign.CENTER;
                icon.x_expand = true;
                const temp = new St.Label({
                    style_class: 'weather-forecast-temp',
                    text: Logic.formatShortTemp(slot.temperature, tempUnit),
                    x_align: Clutter.ActorAlign.CENTER,
                });
                time.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
                temp.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;

                layout.attach(time, col, 0, 1, 1);
                layout.attach(icon, col, 1, 1, 1);
                layout.attach(temp, col, 2, 1, 1);

                if (anyProb) {
                    const prob = new St.Label({
                        style_class: slot.precipProb !== null
                            ? 'regenschirm-forecast-prob'
                            : 'regenschirm-forecast-prob-empty',
                        text: slot.precipProb !== null ? `${slot.precipProb} %` : '–',
                        x_align: Clutter.ActorAlign.CENTER,
                    });
                    prob.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
                    layout.attach(prob, col, 3, 1, 1);
                }
            });
            this._forecastGrid.show();
        } else {
            this._forecastGrid.hide();
        }

        // Contextual footer: sunrise/sunset + UV/AQI/Pollen only when elevated
        const meta = Logic.buildMetaLine(this._data.sun, this._data.air, nowMs, de, {
            dwdUvResp: this._data.dwdUv,
            pollenResp: this._data.pollen,
            config: this._config,
            lat: this._location.lat,
            lon: this._location.lon,
        });
        if (meta) {
            if (meta.sun) {
                this._sunIcon.icon_name = meta.sun.icon;
                this._sunLabel.text = meta.sun.text;
                this._sunBox.show();
            } else {
                this._sunBox.hide();
            }

            this._badgesBox.destroy_all_children();
            for (const badge of [meta.uv, meta.aqi, meta.pollen]) {
                if (!badge)
                    continue;
                const box = new St.BoxLayout({
                    style_class: `regenschirm-badge regenschirm-badge-${badge.level}`,
                    y_align: Clutter.ActorAlign.CENTER,
                });
                const dot = new St.Widget({
                    style_class: `regenschirm-badge-dot regenschirm-badge-dot-${badge.level}`,
                    y_align: Clutter.ActorAlign.CENTER,
                });
                const label = new St.Label({
                    style_class: 'regenschirm-badge-label',
                    text: badge.text,
                    y_align: Clutter.ActorAlign.CENTER,
                });
                box.add_child(dot);
                box.add_child(label);
                this._badgesBox.add_child(box);
            }
            this._badgesBox.visible = this._badgesBox.get_n_children() > 0;
            this._metaBox.show();
        } else {
            this._metaBox.hide();
        }
    }

    _showStatus(text) {
        this.remove_style_class_name('rs-civil-alert');
        this._setWeatherBackground(null);
        this._heroBox.hide();
        this._alertBox.hide();
        this._stormBox.hide();
        this._nowcastBox.hide();
        this._forecastGrid.hide();
        this._metaBox.hide();
        this._statusLabel.text = text;
        this._statusLabel.show();
    }

    destroy() {
        this._destroyed = true;
        this._fetchGen++;

        if (this._reloadTimerId) {
            GLib.source_remove(this._reloadTimerId);
            this._reloadTimerId = 0;
        }
        this._stopRefreshTimer();
        for (const m of this._monitors)
            m.cancel();
        this._monitors = [];

        this._stopGeoclue();
        this._gclue = null;

        if (this._locationSettings && this._locationSettingsId) {
            this._locationSettings.disconnect(this._locationSettingsId);
            this._locationSettingsId = 0;
        }
        this._locationSettings = null;

        if (this._cancellable) {
            this._cancellable.cancel();
            this._cancellable = null;
        }
        if (this._session) {
            this._session.abort();
            this._session = null;
        }

        super.destroy();
    }
});

export default class RegenschirmExtension extends Extension {
    enable() {
        const dateMenu = Main.panel.statusArea.dateMenu;
        this._origWeather = dateMenu?._weatherItem ?? null;
        const parent = this._origWeather?.get_parent() ?? dateMenu?._displaysSection?.child ?? null;
        if (!parent)
            return;

        if (this._origWeather) {
            this._origWeather.hide();
            // GNOME Shell's WeatherSection._sync() flips visible back to true on updates.
            this._origVisibleId = this._origWeather.connect('notify::visible', () => {
                if (this._origWeather?.visible)
                    this._origWeather.hide();
            });
        }

        this._widget = new RegenschirmSection(this.path);
        if (this._origWeather)
            parent.insert_child_above(this._widget, this._origWeather);
        else
            parent.add_child(this._widget);
    }

    disable() {
        if (this._origWeather && this._origVisibleId) {
            this._origWeather.disconnect(this._origVisibleId);
            this._origVisibleId = 0;
        }
        if (this._widget) {
            this._widget.destroy();
            this._widget = null;
        }
        if (this._origWeather) {
            if (typeof this._origWeather._sync === 'function')
                this._origWeather._sync();
            else
                this._origWeather.show();
            this._origWeather = null;
        }
    }
}
