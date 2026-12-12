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
        stormActive: 'Gewitter in der Nähe',
        stormSoon: 'Gewitter in wenigen Min.',
        stormIn: 'Gewitter in ca. {m} Min.',
        pollenMod: 'Mäßig',
        pollenModHigh: 'Mittel–Hoch',
        pollenHigh: 'Hoch',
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
        stormActive: 'Thunderstorm nearby',
        stormSoon: 'Thunderstorm in a few min',
        stormIn: 'Thunderstorm in ~{m} min',
        pollenMod: 'Moderate',
        pollenModHigh: 'Mod.–High',
        pollenHigh: 'High',
    };
    return table[key] ?? key;
}

export function weatherIcon(apiIcon) {
    switch (apiIcon ?? '') {
    case 'clear-day': return 'regenschirm-clear-day';
    case 'clear-night': return 'regenschirm-clear-night';
    case 'partly-cloudy-day': return 'regenschirm-partly-cloudy-day';
    case 'partly-cloudy-night': return 'regenschirm-partly-cloudy-night';
    case 'fog': return 'regenschirm-fog';
    case 'rain': return 'regenschirm-rain';
    case 'sleet': return 'regenschirm-sleet';
    case 'snow': return 'regenschirm-snow';
    case 'hail': return 'regenschirm-hail';
    case 'thunderstorm': return 'regenschirm-thunderstorm';
    case 'wind': return 'regenschirm-wind';
    default: return 'regenschirm-cloudy';
    }
}

export function weatherBgClass(apiIcon) {
    switch (apiIcon ?? '') {
    case 'clear-day':
    case 'partly-cloudy-day': return 'regenschirm-bg-clear-day';
    case 'clear-night':
    case 'partly-cloudy-night': return 'regenschirm-bg-clear-night';
    case 'fog': return 'regenschirm-bg-fog';
    case 'rain':
    case 'sleet': return 'regenschirm-bg-rain';
    case 'snow': return 'regenschirm-bg-snow';
    case 'thunderstorm':
    case 'hail': return 'regenschirm-bg-storm';
    default: return 'regenschirm-bg-cloudy';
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

export function formatAlertExpiry(expiresIso, nowMs, de, twelveHour = systemClock12h()) {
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
    const clock = formatClock(ms, twelveHour);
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

    // Civil warnings outrank DWD, then severity within each group.
    const weight = a => (a.source && a.source !== 'DWD' ? 10 : 0) + severityRank(a.severity);
    active.sort((a, b) => weight(b) - weight(a));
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
        civil: !!top.source && top.source !== 'DWD',
        extraCount: active.length - 1,
    };
}

/** 9-digit DWD Warncell -> 12-digit ARS for the NINA dashboard. */
export function arsFromWarnCell(warnCellId) {
    const cell = String(warnCellId ?? '');
    if (!/^[0-9]{9}$/.test(cell))
        return null;
    const first = cell[0];
    if (first === '1' || first === '7' || first === '8')
        return `${cell.slice(1, 6)}0000000`;
    return null;
}

/**
 * Convert NINA dashboard entries into alert objects shaped like Bright Sky's.
 * DWD entries (Bright Sky already carries them) and cancellations are dropped.
 */
export function civilAlertsFromDashboard(items) {
    if (!Array.isArray(items))
        return [];
    return items.filter(item => {
        const data = item?.payload?.data ?? {};
        const id = String(item?.id ?? '');
        if (String(data.provider ?? '').toUpperCase() === 'DWD')
            return false;
        if (id.toLowerCase().startsWith('dwd.'))
            return false;
        if (!/^[A-Za-z0-9._-]{1,160}$/.test(id))
            return false;
        const title = String(data.headline ?? item?.i18nTitle?.de ?? '');
        if (String(data.msgType ?? '').toLowerCase() === 'cancel')
            return false;
        if (/^entwarnung/i.test(title))
            return false;
        return true;
    }).map(item => {
        const data = item.payload?.data ?? {};
        const title = String(data.headline ?? item?.i18nTitle?.de ?? '');
        return {
            id: String(item.id),
            severity: String(data.severity ?? 'minor').toLowerCase(),
            onset: item.effective ?? item.onset ?? item.sent ?? '',
            expires: item.expires ?? null,
            event_de: title,
            event_en: title,
            headline_de: title,
            headline_en: title,
            source: String(data.provider ?? 'NINA').toUpperCase(),
        };
    });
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
    if (!Array.isArray(frames) || frames.length === 0 || frames.length > 64 ||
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
    // The widget asks for a ~1 km crop, so a real grid is tiny. Cap both the
    // bytes and the frame count: this runs synchronously on the compositor
    // thread and must never inflate a multi-gigabyte payload.
    if (!Number.isSafeInteger(expectedBytes) || expectedBytes > 64 * 1024)
        return null;
    const byteOffset = (row * width + col) * 2;
    // Decode each response once; _render() runs every minute while the
    // calendar is open and must not re-inflate the same frames. Key the cache
    // on the frame array so a spread/edited response is decoded again.
    let samples;
    const cached = radarResp.__regenschirmSamples;
    if (cached && cached.frames === frames) {
        samples = cached.samples;
    } else {
        samples = [];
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
        samples.sort((a, b) => a.ms - b.ms);
        radarResp.__regenschirmSamples = {frames, samples};
    }

    if (samples.length === 0)
        return null;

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

export function buildMetaLine(sunResp, airResp, nowMs, de, opts = {}) {
    const {dwdUvResp = null, pollenResp = null, config = null, lat = null, lon = null} = opts;
    let sun = null;
    const riseMs = sunResp?.sunrise ? Date.parse(sunResp.sunrise) : NaN;
    const setMs = sunResp?.sunset ? Date.parse(sunResp.sunset) : NaN;
    if (!Number.isNaN(riseMs) && nowMs < riseMs)
        sun = {icon: 'daytime-sunrise-symbolic', text: `↑ ${formatClock(riseMs)}`};
    else if (!Number.isNaN(setMs) && nowMs < setMs)
        sun = {icon: 'daytime-sunset-symbolic', text: `↓ ${formatClock(setMs)}`};
    // After sunset both of today's events are past; hide instead of showing
    // this morning's sunrise as if it were upcoming.

    let uv = null;
    const rawUv = airResp?.current?.uv_index;
    const curUv = (typeof rawUv === 'number' && !Number.isNaN(rawUv)) ? Math.round(rawUv) : null;
    const peakUv = pickUvPeak(dwdUvResp, airResp, lat, lon, nowMs);
    const hasUpcomingHourlyUv = Array.isArray(airResp?.hourly?.time) &&
        Array.isArray(airResp?.hourly?.uv_index) &&
        airResp.hourly.time.some((ts, i) => {
            const ms = Date.parse(ts);
            const v = airResp.hourly.uv_index[i];
            return !Number.isNaN(ms) && ms >= nowMs && typeof v === 'number' && Math.round(v) >= 3;
        });
    const beforeSunset = !Number.isNaN(setMs)
        ? nowMs < setMs
        : (hasUpcomingHourlyUv || new Date(nowMs).getHours() < 18);
    if (curUv !== null && curUv >= 3) {
        const level = curUv >= 8 ? 'danger' : curUv >= 6 ? 'high' : 'warn';
        uv = {text: `UV ${curUv}`, level};
    } else if (beforeSunset && peakUv !== null && peakUv >= 3) {
        const level = peakUv >= 8 ? 'danger' : peakUv >= 6 ? 'high' : 'warn';
        uv = {text: `UV Max ${peakUv}`, level};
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

    const pollen = pickPollenBadge(pollenResp, lat, lon, config?.pollen_filter, de);

    if (!sun && !uv && !aqi && !pollen)
        return null;
    return {sun, uv, aqi, pollen};
}

function distanceKm(aLat, aLon, bLat, bLon) {
    const R = 6371.0088;
    const toRad = d => d * Math.PI / 180;
    const dLat = toRad(bLat - aLat);
    const dLon = toRad(bLon - aLon);
    const h = Math.sin(dLat / 2) ** 2 +
        Math.cos(toRad(aLat)) * Math.cos(toRad(bLat)) * Math.sin(dLon / 2) ** 2;
    return 2 * R * Math.asin(Math.sqrt(h));
}

export const UV_STATIONS = [
    ['Arkona', 54.6817, 13.4367], ['Berlin', 52.5656, 13.3108], ['Bonn', 50.7, 7.0333],
    ['Bremen', 53.0464, 8.7994], ['Cottbus', 51.7686, 14.3169], ['Dresden', 51.1292, 13.7561],
    ['Düsseldorf', 51.2972, 6.77], ['Frankfurt/Main', 50.0464, 8.5986], ['Freiburg', 48.0017, 7.8461],
    ['Großer Arber', 49.1139, 13.1353], ['Hahn', 49.9475, 7.2647], ['Hamburg', 53.635, 9.99],
    ['Hannover', 52.4658, 9.6797], ['Kahler Asten', 51.1814, 8.4897], ['Kassel', 51.2978, 9.4436],
    ['Kiel', 54.3778, 10.1447], ['Konstanz', 47.6781, 9.1911], ['Leipzig', 51.4358, 12.2408],
    ['List auf Sylt', 55.0125, 8.4125], ['Magdeburg', 52.1033, 11.5844], ['Marienleuchte', 54.5, 11.2333],
    ['München', 48.1642, 11.5442], ['Neubrandenburg', 53.5483, 13.1931], ['Norderney', 53.7139, 7.1525],
    ['Nürnberg', 49.5044, 11.0569], ['Osnabrück', 52.2572, 8.0544], ['Regensburg', 49.0428, 12.1044],
    ['Rostock', 54.1817, 12.0822], ['Sankt Peter-Ording', 54.3297, 8.6028], ['Seehausen', 52.8928, 11.7306],
    ['Stuttgart', 48.8294, 9.2011], ['Ulm', 48.3847, 9.9539], ['Waren', 53.5228, 12.6669],
    ['Weimar', 50.9756, 11.3094], ['Weinbiet', 49.3769, 8.1225], ['Wernigerode', 51.8478, 10.7697],
    ['Würzburg', 49.7717, 9.9586], ['Zugspitze', 47.4222, 10.9867],
];

export function pickUvPeak(dwdUvResp, airResp, lat, lon, nowMs = Date.now()) {
    if (dwdUvResp?.content && typeof lat === 'number' && typeof lon === 'number' &&
        lat >= 47.2 && lat <= 55.1 && lon >= 5.8 && lon <= 15.1) {
        let bestName = null;
        let bestDist = Infinity;
        for (const [name, sLat, sLon] of UV_STATIONS) {
            const d = distanceKm(lat, lon, sLat, sLon);
            if (d < bestDist) {
                bestDist = d;
                bestName = name;
            }
        }
        if (bestDist <= 200 && bestName) {
            const entry = dwdUvResp.content.find(c => c?.city === bestName);
            const f = entry?.forecast;
            if (f) {
                let dayDiff = 0;
                if (typeof dwdUvResp.forecast_day === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(dwdUvResp.forecast_day)) {
                    const [y, m, d] = dwdUvResp.forecast_day.split('-').map(Number);
                    const now = new Date(nowMs);
                    const todayUtc = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate());
                    const issuedUtc = Date.UTC(y, m - 1, d);
                    dayDiff = Math.round((todayUtc - issuedUtc) / 86400000);
                }
                const v = dayDiff === 0 ? f.today
                    : dayDiff === 1 ? f.tomorrow
                    : dayDiff === 2 ? f.dayafter_to
                    : null;
                if (typeof v === 'number' && !Number.isNaN(v))
                    return Math.round(v);
            }
        }
    }
    const vals = airResp?.hourly?.uv_index;
    if (!Array.isArray(vals))
        return null;
    let peak = 0;
    for (const v of vals) {
        if (typeof v === 'number' && !Number.isNaN(v))
            peak = Math.max(peak, v);
    }
    return peak > 0 ? Math.round(peak) : null;
}

export const POLLEN_REGIONS = [
    [10, 11, 54.4, 8.9], [10, 12, 54.0, 9.8], [20, -1, 53.7, 12.7],
    [30, 31, 53.2, 8.3], [30, 32, 52.8, 10.3], [40, 41, 51.3, 6.8],
    [40, 42, 51.9, 8.6], [40, 43, 51.0, 7.7], [50, -1, 52.4, 13.4],
    [60, 61, 52.4, 11.9], [60, 62, 51.8, 10.6], [70, 71, 51.0, 10.9],
    [70, 72, 50.6, 10.5], [80, 81, 51.3, 13.2], [80, 82, 50.6, 12.9],
    [90, 91, 51.3, 9.5], [90, 92, 50.1, 8.7], [100, 101, 50.0, 7.4],
    [100, 102, 49.7, 7.0], [100, 103, 49.4, 6.9], [110, 111, 48.7, 8.4],
    [110, 112, 48.5, 9.5], [110, 113, 48.2, 8.8], [120, 121, 48.0, 11.5],
    [120, 122, 48.6, 12.4], [120, 123, 49.5, 11.6], [120, 124, 49.9, 10.0],
];

const POLLEN_NAMES = {
    Hasel: ['Hazel', 'Hasel'],
    Erle: ['Alder', 'Erle'],
    Esche: ['Ash', 'Esche'],
    Birke: ['Birch', 'Birke'],
    Graeser: ['Grasses', 'Gräser'],
    Roggen: ['Rye', 'Roggen'],
    Beifuss: ['Mugwort', 'Beifuß'],
    Ambrosia: ['Ragweed', 'Ambrosia'],
};

const POLLEN_RANK = {'0': 0, '0-1': 1, '1': 2, '1-2': 3, '2': 4, '2-3': 5, '3': 6};

export function pickPollenBadge(pollenResp, lat, lon, filterKeys, de) {
    if (!pollenResp?.content || !Array.isArray(filterKeys) || filterKeys.length === 0)
        return null;
    if (typeof lat !== 'number' || typeof lon !== 'number' ||
        lat < 47.2 || lat > 55.1 || lon < 5.8 || lon > 15.1)
        return null;

    let best = null;
    let bestDist = Infinity;
    for (const [reg, part, rLat, rLon] of POLLEN_REGIONS) {
        const d = distanceKm(lat, lon, rLat, rLon);
        if (d < bestDist) {
            bestDist = d;
            best = [reg, part];
        }
    }
    if (!best || bestDist > 160)
        return null;

    const entry = pollenResp.content.find(c => c.region_id === best[0] && c.partregion_id === best[1]);
    if (!entry?.Pollen)
        return null;

    let topKey = null;
    let topCode = null;
    let topRank = -1;
    for (const key of filterKeys) {
        const code = entry.Pollen?.[key]?.today;
        const rank = POLLEN_RANK[code] ?? -1;
        if (rank >= 4 && rank > topRank) {
            topRank = rank;
            topKey = key;
            topCode = code;
        }
    }
    if (!topKey)
        return null;

    const name = POLLEN_NAMES[topKey]?.[de ? 1 : 0] ?? topKey;
    const lvlKey = topCode === '3' ? 'pollenHigh' : topCode === '2-3' ? 'pollenModHigh' : 'pollenMod';
    const level = topCode === '3' ? 'danger' : topCode === '2-3' ? 'high' : 'warn';
    return {text: `${name} · ${t(lvlKey, de)}`, level};
}

export function pointInRing(lat, lon, ring) {
    if (!Array.isArray(ring) || ring.length < 3)
        return false;
    let inside = false;
    for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
        const [xi, yi] = ring[i]; // GeoJSON coordinates are [lon, lat]
        const [xj, yj] = ring[j];
        if ((yi > lat) !== (yj > lat)) {
            const xInt = (xj - xi) * (lat - yi) / (yj - yi) + xi;
            if (lon < xInt)
                inside = !inside;
        }
    }
    return inside;
}

function pointInGeoJsonPolygon(lat, lon, rings) {
    if (!Array.isArray(rings) || rings.length === 0 || !pointInRing(lat, lon, rings[0]))
        return false;
    for (let i = 1; i < rings.length; i++) {
        if (pointInRing(lat, lon, rings[i]))
            return false;
    }
    return true;
}

export function decodeStormNowcast(fc, lat, lon, nowMs) {
    const features = fc?.features;
    if (!Array.isArray(features) || features.length === 0)
        return null;
    if (typeof lat !== 'number' || typeof lon !== 'number')
        return null;

    const current = Math.floor(nowMs / 300000);
    const activeBuckets = new Set();
    for (const f of features) {
        if (f?.properties?.OBJECT_TYPE_ID !== 2)
            continue;
        const ms = Date.parse(f?.properties?.VALID_DATE ?? '');
        if (Number.isNaN(ms))
            continue;
        const b = Math.floor(ms / 300000);
        if (b < current - 1 || b > current + 24)
            continue;
        const geom = f.geometry;
        if (!geom)
            continue;
        let hit = false;
        if (geom.type === 'Polygon')
            hit = pointInGeoJsonPolygon(lat, lon, geom.coordinates);
        else if (geom.type === 'MultiPolygon' && Array.isArray(geom.coordinates))
            hit = geom.coordinates.some(p => pointInGeoJsonPolygon(lat, lon, p));
        if (hit)
            activeBuckets.add(b);
    }
    if (activeBuckets.size === 0)
        return null;

    if (activeBuckets.has(current)) {
        let endsAtMs = null;
        for (let b = current + 1; b <= current + 21; b++) {
            if (!activeBuckets.has(b)) {
                endsAtMs = b * 300000;
                break;
            }
        }
        return {state: 'active', endsAtMs};
    }

    let start = null;
    for (let b = current + 1; b <= current + 24; b++) {
        if (activeBuckets.has(b)) {
            start = b;
            break;
        }
    }
    if (start === null)
        return null;

    const startsInMin = Math.max(0, Math.floor((start * 300000 - nowMs) / 60000));
    let endsAtMs = null;
    for (let b = start + 1; b <= current + 21; b++) {
        if (!activeBuckets.has(b)) {
            endsAtMs = b * 300000;
            break;
        }
    }
    return {state: 'starting', startsInMin, endsAtMs};
}

export function formatStormNowcast(nc, de) {
    if (!nc)
        return null;
    const head = nc.state === 'active'
        ? t('stormActive', de)
        : nc.startsInMin <= 5
            ? t('stormSoon', de)
            : t('stormIn', de).replace('{m}', String(nc.startsInMin));
    if (nc.endsAtMs) {
        const tail = t('untilAbout', de).replace('{time}', formatClock(nc.endsAtMs));
        return `${head} · ${tail}`;
    }
    return head;
}
