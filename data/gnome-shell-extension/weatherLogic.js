/* Pure formatting and weather-data helpers for the Regenschirm shell widget.
 * Kept free of GNOME Shell UI imports so `gjs -m` can run unit checks directly.
 */

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

export const RAIN_THRESHOLD = 2; // 0.01 mm / 5 min => 0.24 mm/h (matches src/radar.rs)

const BEAUFORT_LIMITS = [0.2, 1.5, 3.3, 5.4, 7.9, 10.7, 13.8, 17.1, 20.7, 24.4, 28.4, 32.6];

const COMPASS_DE = ['N', 'NO', 'O', 'SO', 'S', 'SW', 'W', 'NW'];
const COMPASS_EN = ['N', 'NE', 'E', 'SE', 'S', 'SW', 'W', 'NW'];

const WEEKDAYS_DE = ['So', 'Mo', 'Di', 'Mi', 'Do', 'Fr', 'Sa'];
const WEEKDAYS_EN = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

const CONDITIONS_DE = {
    dry: 'Trocken',
    fog: 'Nebel',
    rain: 'Regen',
    sleet: 'Schneeregen',
    snow: 'Schnee',
    hail: 'Hagel',
    thunderstorm: 'Gewitter',
};

const CONDITIONS_EN = {
    dry: 'Dry',
    fog: 'Fog',
    rain: 'Rain',
    sleet: 'Sleet',
    snow: 'Snow',
    hail: 'Hail',
    thunderstorm: 'Thunderstorm',
};

export function detectSystemGerman() {
    for (const lang of GLib.get_language_names()) {
        if (!lang)
            continue;
        if (lang === 'C' || lang === 'POSIX' || lang.startsWith('C.'))
            return false;
        return lang.startsWith('de');
    }
    return false;
}

export function isGerman(config) {
    if (config?.language === 'de')
        return true;
    if (config?.language === 'en')
        return false;
    return detectSystemGerman();
}

export function t(key, de) {
    const table = de ? {
        myLocation: 'Mein Standort',
        loading: 'Lade Wetter…',
        unavailable: 'Wetterdaten nicht verfügbar',
        noLocation: 'Standort in Regenschirm wählen…',
        gusts: 'Böen',
        raining: 'Regnet',
        rainSoon: 'Regen in wenigen Min.',
        rainIn: 'Regen in ca. {m} Min.',
        untilAbout: 'bis ca. {time}',
        until: 'bis {time}',
        dryNext2h: 'Trocken (nächste 2 Std.)',
        warning: 'Wetterwarnung',
        aqiModerate: 'Mäßig',
        aqiPoor: 'Schlecht',
        aqiVeryPoor: 'Sehr schlecht',
        aqiExtreme: 'Extrem schlecht',
    } : {
        myLocation: 'My location',
        loading: 'Loading weather…',
        unavailable: 'Weather data unavailable',
        noLocation: 'Choose a location in Regenschirm…',
        gusts: 'Gusts',
        raining: 'Raining',
        rainSoon: 'Rain in a few min',
        rainIn: 'Rain in ~{m} min',
        untilAbout: 'until ~{time}',
        until: 'until {time}',
        dryNext2h: 'Dry (next 2 h)',
        warning: 'Weather warning',
        aqiModerate: 'Moderate',
        aqiPoor: 'Poor',
        aqiVeryPoor: 'Very poor',
        aqiExtreme: 'Extremely poor',
    };
    return table[key] ?? key;
}

export function weatherIcon(apiIcon) {
    switch (apiIcon ?? '') {
    case 'clear-day': return 'weather-clear-symbolic';
    case 'clear-night': return 'weather-clear-night-symbolic';
    case 'partly-cloudy-day': return 'weather-few-clouds-symbolic';
    case 'partly-cloudy-night': return 'weather-few-clouds-night-symbolic';
    case 'fog': return 'weather-fog-symbolic';
    case 'rain': return 'weather-showers-symbolic';
    case 'sleet': return 'weather-showers-scattered-symbolic';
    case 'snow': return 'weather-snow-symbolic';
    case 'hail': return 'weather-showers-symbolic';
    case 'thunderstorm': return 'weather-storm-symbolic';
    case 'wind': return 'weather-windy-symbolic';
    default: return 'weather-overcast-symbolic';
    }
}

export function conditionText(cond, de) {
    if (!cond)
        return '';
    return (de ? CONDITIONS_DE : CONDITIONS_EN)[cond] ?? '';
}

function fmtNum(val, dec, de) {
    const s = val.toFixed(dec);
    return de ? s.replace('.', ',') : s;
}

function convertTemp(celsius, unit) {
    if (unit === 'f')
        return celsius * 9 / 5 + 32;
    if (unit === 'k')
        return celsius + 273.15;
    return celsius;
}

export function formatHeroTemp(celsius, unit, de) {
    if (typeof celsius !== 'number' || Number.isNaN(celsius))
        return '–';
    const v = convertTemp(celsius, unit);
    const suffix = unit === 'f' ? '°F' : unit === 'k' ? 'K' : '°C';
    return `${fmtNum(v, 1, de)} ${suffix}`;
}

export function formatShortTemp(celsius, unit) {
    if (typeof celsius !== 'number' || Number.isNaN(celsius))
        return '–';
    const v = Math.round(convertTemp(celsius, unit));
    if (unit === 'k')
        return `${v} K`;
    return `${v}°`;
}

export function beaufort(kmh) {
    const ms = kmh / 3.6;
    for (let i = 0; i < BEAUFORT_LIMITS.length; i++) {
        if (ms <= BEAUFORT_LIMITS[i])
            return i;
    }
    return 12;
}

export function compass(deg, de) {
    if (typeof deg !== 'number' || Number.isNaN(deg))
        return '';
    const idx = Math.round((((deg % 360) + 360) % 360) / 45) % 8;
    return (de ? COMPASS_DE : COMPASS_EN)[idx];
}

export function formatWindSpeed(kmh, unit, de) {
    switch (unit) {
    case 'ms': return `${fmtNum(kmh / 3.6, 1, de)} m/s`;
    case 'mph': return `${Math.round(kmh * 0.621371)} mph`;
    case 'kn': return `${Math.round(kmh / 1.852)} kn`;
    case 'bft': return `${beaufort(kmh)} Bft`;
    default: return `${Math.round(kmh)} km/h`;
    }
}

export function formatWindSummary(speedKmh, dirDeg, gustKmh, unit, de) {
    if (typeof gustKmh === 'number' && !Number.isNaN(gustKmh) &&
        gustKmh >= 40 && (typeof speedKmh !== 'number' || gustKmh >= speedKmh + 10))
        return `${t('gusts', de)} ${formatWindSpeed(gustKmh, unit, de)}`;
    if (typeof speedKmh !== 'number' || Number.isNaN(speedKmh))
        return '';
    const dir = compass(dirDeg, de);
    const speed = formatWindSpeed(speedKmh, unit, de);
    return dir ? `${dir} ${speed}` : speed;
}

// undefined = not looked up yet, null = schema missing (minimal setups).
let interfaceSettings;

function systemClock12h() {
    if (interfaceSettings === undefined) {
        const schema = Gio.SettingsSchemaSource.get_default()
            ?.lookup('org.gnome.desktop.interface', true);
        // has_key: reading a key the schema lacks aborts the whole process.
        interfaceSettings = schema?.has_key('clock-format')
            ? new Gio.Settings({settings_schema: schema}) : null;
    }
    return interfaceSettings?.get_string('clock-format') === '12h';
}

export function formatClock(ms, twelveHour = systemClock12h()) {
    const d = new Date(ms);
    const h = d.getHours();
    const mm = String(d.getMinutes()).padStart(2, '0');
    if (twelveHour)
        return `${h % 12 || 12}:${mm} ${h < 12 ? 'AM' : 'PM'}`;
    return `${String(h).padStart(2, '0')}:${mm}`;
}

export function formatAlertExpiry(expiresIso, nowMs, de) {
    if (!expiresIso)
        return '';
    const ms = Date.parse(expiresIso);
    if (Number.isNaN(ms))
        return '';
    const exp = new Date(ms);
    const now = new Date(nowMs);
    const sameDay = exp.getFullYear() === now.getFullYear() &&
        exp.getMonth() === now.getMonth() &&
        exp.getDate() === now.getDate();
    const clock = formatClock(ms);
    const timeStr = sameDay
        ? clock
        : `${(de ? WEEKDAYS_DE : WEEKDAYS_EN)[exp.getDay()]} ${clock}`;
    return t('until', de).replace('{time}', timeStr);
}

export function buildHourlyView(records, nowMs) {
    if (!Array.isArray(records) || records.length === 0)
        return {slots: [], tmin: null, tmax: null};

    const parsed = [];
    for (const r of records) {
        const ms = Date.parse(r?.timestamp ?? '');
        if (!Number.isNaN(ms))
            parsed.push({ms, r});
    }
    parsed.sort((a, b) => a.ms - b.ms);

    const end24 = nowMs + 24 * 60 * 60 * 1000;
    const start24 = nowMs - 60 * 60 * 1000;
    let tmin = null;
    let tmax = null;
    for (const {ms, r} of parsed) {
        if (ms < start24 || ms > end24)
            continue;
        if (typeof r.temperature === 'number' && !Number.isNaN(r.temperature)) {
            tmin = tmin === null ? r.temperature : Math.min(tmin, r.temperature);
            tmax = tmax === null ? r.temperature : Math.max(tmax, r.temperature);
        }
    }

    const slots = [];
    for (const {ms, r} of parsed) {
        if (ms < nowMs || ms > end24)
            continue;
        const prob = typeof r.precipitation_probability === 'number' && !Number.isNaN(r.precipitation_probability)
            ? Math.round(r.precipitation_probability)
            : null;
        slots.push({
            ms,
            time: formatClock(ms),
            icon: weatherIcon(r.icon),
            temperature: r.temperature ?? null,
            precipProb: prob && prob > 0 ? prob : null,
        });
        if (slots.length >= 5)
            break;
    }

    return {slots, tmin, tmax};
}

function severityRank(sev) {
    switch (sev ?? '') {
    case 'extreme': return 3;
    case 'severe': return 2;
    case 'moderate': return 1;
    case 'minor': return 0;
    default: return -1;
    }
}

export function pickTopAlert(alertsResp, nowMs, de) {
    const list = alertsResp?.alerts;
    if (!Array.isArray(list) || list.length === 0)
        return null;

    const active = list.filter(a => {
        if (!a?.expires)
            return true;
        const exp = Date.parse(a.expires);
        return Number.isNaN(exp) || exp > nowMs;
    });
    if (active.length === 0)
        return null;

    active.sort((a, b) => severityRank(b.severity) - severityRank(a.severity));
    const top = active[0];
    const title = (de ? (top.event_de || top.event_en || top.headline_de || top.headline_en)
        : (top.event_en || top.event_de || top.headline_en || top.headline_de)) || t('warning', de);
    const until = formatAlertExpiry(top.expires, nowMs, de);
    const severity = ['minor', 'moderate', 'severe', 'extreme'].includes(top.severity)
        ? top.severity
        : 'minor';
    return {
        title,
        until,
        severity,
        extraCount: active.length - 1,
    };
}

export function inflateZlib(compressedBytes, expectedBytes) {
    const mem = Gio.MemoryInputStream.new_from_bytes(GLib.Bytes.new(compressedBytes));
    const decompressor = new Gio.ZlibDecompressor({
        format: Gio.ZlibCompressorFormat.ZLIB,
    });
    const stream = new Gio.ConverterInputStream({
        base_stream: mem,
        converter: decompressor,
    });
    const chunks = [];
    let total = 0;
    while (true) {
        const bytes = stream.read_bytes(4096, null);
        const arr = bytes.toArray();
        if (arr.length === 0)
            break;
        total += arr.length;
        // A compression bomb must not allocate more than the grid itself.
        if (total > expectedBytes)
            throw new Error('radar payload too large');
        chunks.push(arr);
    }
    const out = new Uint8Array(total);
    let offset = 0;
    for (const c of chunks) {
        out.set(c, offset);
        offset += c.length;
    }
    return out;
}

/**
 * Decode a Bright Sky compressed radar response at `latlon_position` and compute
 * the rain episode around `nowMs`, matching `src/radar.rs::nowcast`.
 */
export function decodeRadarNowcast(radarResp, nowMs) {
    const frames = radarResp?.radar;
    const bbox = radarResp?.bbox;
    const pos = radarResp?.latlon_position;
    if (!Array.isArray(frames) || frames.length === 0 ||
        !Array.isArray(bbox) || bbox.length !== 4 ||
        typeof pos?.x !== 'number' || typeof pos?.y !== 'number')
        return null;

    const width = bbox[3] - bbox[1] + 1;
    const height = bbox[2] - bbox[0] + 1;
    const col = Math.round(pos.x);
    const row = Math.round(pos.y);
    if (width <= 0 || height <= 0 || col < 0 || row < 0 || col >= width || row >= height)
        return null;

    const expectedBytes = width * height * 2;
    if (!Number.isSafeInteger(expectedBytes) || expectedBytes > 8 * 1024 * 1024)
        return null;
    const byteOffset = (row * width + col) * 2;
    const samples = [];

    for (const f of frames) {
        const ms = Date.parse(f?.timestamp ?? '');
        if (Number.isNaN(ms) || typeof f?.precipitation_5 !== 'string')
            continue;
        try {
            const raw = inflateZlib(GLib.base64_decode(f.precipitation_5), expectedBytes);
            if (raw.length !== expectedBytes)
                continue;
            const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
            samples.push({ms, value: view.getInt16(byteOffset, true)});
        } catch {
            continue;
        }
    }

    if (samples.length === 0)
        return null;
    samples.sort((a, b) => a.ms - b.ms);

    let current = -1;
    for (let i = samples.length - 1; i >= 0; i--) {
        if (samples[i].ms <= nowMs) {
            current = i;
            break;
        }
    }
    if (current < 0)
        return null;
    if (nowMs - samples[current].ms > 15 * 60 * 1000)
        return null;

    if (samples[current].value >= RAIN_THRESHOLD) {
        const end = samples.slice(current + 1).find(s => s.value < RAIN_THRESHOLD);
        return {state: 'raining', endsAtMs: end?.ms ?? null};
    }

    const startIdx = samples.findIndex((s, i) => i > current && s.value >= RAIN_THRESHOLD);
    if (startIdx < 0) {
        // Bright Sky ends the frames 2 h after its newest radar run, which is up
        // to ~9 min old: allow the same 15 min the current frame may be old.
        const horizon = nowMs + (2 * 60 - 15) * 60 * 1000;
        const future = samples.slice(current);
        const covered = samples[samples.length - 1].ms >= horizon &&
            future.every((s, i) => i === 0 || s.ms - future[i - 1].ms === 5 * 60 * 1000);
        return covered ? {state: 'dry'} : null;
    }

    const startsInMin = Math.max(0, Math.floor((samples[startIdx].ms - nowMs) / 60000));
    const end = samples.slice(startIdx + 1).find(s => s.value < RAIN_THRESHOLD);
    return {state: 'starting', startsInMin, endsAtMs: end?.ms ?? null};
}

export function formatNowcast(nc, de) {
    if (!nc)
        return null;
    if (nc.state === 'dry')
        return {active: false, text: t('dryNext2h', de)};

    let head;
    if (nc.state === 'raining')
        head = t('raining', de);
    else if (nc.startsInMin <= 5)
        head = t('rainSoon', de);
    else
        head = t('rainIn', de).replace('{m}', String(nc.startsInMin));

    if (nc.endsAtMs) {
        const tail = t('untilAbout', de).replace('{time}', formatClock(nc.endsAtMs));
        return {active: true, text: `${head} · ${tail}`};
    }
    return {active: true, text: head};
}

export function buildMetaLine(sunResp, airResp, nowMs, de) {
    let sun = null;
    const riseMs = sunResp?.sunrise ? Date.parse(sunResp.sunrise) : NaN;
    const setMs = sunResp?.sunset ? Date.parse(sunResp.sunset) : NaN;
    if (!Number.isNaN(riseMs) && nowMs < riseMs)
        sun = {icon: 'daytime-sunrise-symbolic', text: formatClock(riseMs)};
    else if (!Number.isNaN(setMs) && nowMs < setMs)
        sun = {icon: 'daytime-sunset-symbolic', text: formatClock(setMs)};
    // After sunset both of today's events are past; hide instead of showing
    // this morning's sunrise as if it were upcoming.

    let uv = null;
    const rawUv = airResp?.current?.uv_index;
    if (typeof rawUv === 'number' && !Number.isNaN(rawUv)) {
        const v = Math.round(rawUv);
        if (v >= 3) {
            const level = v >= 8 ? 'danger' : v >= 6 ? 'high' : 'warn';
            uv = {text: `UV ${v}`, level};
        }
    }

    let aqi = null;
    const rawAqi = airResp?.current?.european_aqi;
    if (typeof rawAqi === 'number' && !Number.isNaN(rawAqi)) {
        const v = Math.round(rawAqi);
        if (v > 40) {
            let bandKey;
            let level;
            if (v <= 60) {
                bandKey = 'aqiModerate';
                level = 'warn';
            } else if (v <= 80) {
                bandKey = 'aqiPoor';
                level = 'high';
            } else if (v <= 100) {
                bandKey = 'aqiVeryPoor';
                level = 'danger';
            } else {
                bandKey = 'aqiExtreme';
                level = 'danger';
            }
            aqi = {text: `AQI ${v} · ${t(bandKey, de)}`, level};
        }
    }

    if (!sun && !uv && !aqi)
        return null;
    return {sun, uv, aqi};
}
