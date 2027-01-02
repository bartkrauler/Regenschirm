/* Pure formatting/localization helpers for the Regenschirm shell widget.
 * Consumes the WidgetSnapshot JSON built by the Rust core over D-Bus
 * (`WidgetData.GetSnapshot`; schema in src/search_provider.rs):
 *   {provider, place, updated_ms, current: {timestamp, temperature, icon,
 *    condition, wind_speed, wind_direction, wind_gust}, tmin_24h, tmax_24h,
 *    hourly_5h[], alerts[], rain_nowcast, storm_nowcast, sun: {sunrise, sunset},
 *    uv_current, uv_peak, aqi, pollen: {kind, level}}
 * Units stay metric (Celsius, km/h, degrees); these helpers apply the config's
 * unit and language preferences locally.
 *
 * Kept free of GNOME Shell UI imports (only Gio/GLib for system language and
 * clock format) so `gjs -m tests/weather_logic_test.js` can run unit checks
 * directly without a Shell session.
 */

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const BEAUFORT_LIMITS = [0.2, 1.5, 3.3, 5.4, 7.9, 10.7, 13.8, 17.1, 20.7, 24.4, 28.4, 32.6];

const COMPASS = {
    de: ['N', 'NO', 'O', 'SO', 'S', 'SW', 'W', 'NW'],
    en: ['N', 'NE', 'E', 'SE', 'S', 'SW', 'W', 'NW'],
    es: ['N', 'NE', 'E', 'SE', 'S', 'SO', 'O', 'NO'],
    fr: ['N', 'NE', 'E', 'SE', 'S', 'SO', 'O', 'NO'],
    sv: ['N', 'NO', 'Ö', 'SO', 'S', 'SV', 'V', 'NV'],
    nb: ['N', 'NØ', 'Ø', 'SØ', 'S', 'SV', 'V', 'NV'],
    da: ['N', 'NØ', 'Ø', 'SØ', 'S', 'SV', 'V', 'NV'],
    fi: ['P', 'KO', 'I', 'KA', 'E', 'LO', 'L', 'LU'],
    pl: ['N', 'NE', 'E', 'SE', 'S', 'SW', 'Z', 'NZ'],
};

const WEEKDAYS = {
    de: ['So', 'Mo', 'Di', 'Mi', 'Do', 'Fr', 'Sa'],
    en: ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'],
    es: ['dom', 'lun', 'mar', 'mié', 'jue', 'vie', 'sáb'],
    fr: ['dim.', 'lun.', 'mar.', 'mer.', 'jeu.', 'ven.', 'sam.'],
    sv: ['sön', 'mån', 'tis', 'ons', 'tor', 'fre', 'lör'],
    nb: ['søn.', 'man.', 'tir.', 'ons.', 'tor.', 'fre.', 'lør.'],
    da: ['søn.', 'man.', 'tir.', 'ons.', 'tor.', 'fre.', 'lør.'],
    fi: ['su', 'ma', 'ti', 'ke', 'to', 'pe', 'la'],
    pl: ['niedz.', 'pon.', 'wt.', 'śr.', 'czw.', 'pt.', 'sob.'],
};

const CONDITIONS = {
    de: {dry: 'Trocken', fog: 'Nebel', rain: 'Regen', sleet: 'Schneeregen', snow: 'Schnee', hail: 'Hagel', thunderstorm: 'Gewitter'},
    en: {dry: 'Dry', fog: 'Fog', rain: 'Rain', sleet: 'Sleet', snow: 'Snow', hail: 'Hail', thunderstorm: 'Thunderstorm'},
    es: {dry: 'Seco', fog: 'Niebla', rain: 'Lluvia', sleet: 'Aguanieve', snow: 'Nieve', hail: 'Granizo', thunderstorm: 'Tormenta'},
    fr: {dry: 'Sec', fog: 'Brouillard', rain: 'Pluie', sleet: 'Pluie et neige', snow: 'Neige', hail: 'Grêle', thunderstorm: 'Orage'},
    sv: {dry: 'Torrt', fog: 'Dimma', rain: 'Regn', sleet: 'Snöblandat regn', snow: 'Snö', hail: 'Hagel', thunderstorm: 'Åska'},
    nb: {dry: 'Tørt', fog: 'Tåke', rain: 'Regn', sleet: 'Sludd', snow: 'Snø', hail: 'Hagl', thunderstorm: 'Tordenvær'},
    da: {dry: 'Tørt', fog: 'Tåge', rain: 'Regn', sleet: 'Slud', snow: 'Sne', hail: 'Hagl', thunderstorm: 'Tordenvejr'},
    fi: {dry: 'Kuivaa', fog: 'Sumua', rain: 'Sadetta', sleet: 'Räntää', snow: 'Lunta', hail: 'Rakeita', thunderstorm: 'Ukkosta'},
    pl: {dry: 'Sucho', fog: 'Mgła', rain: 'Deszcz', sleet: 'Deszcz ze śniegiem', snow: 'Śnieg', hail: 'Grad', thunderstorm: 'Burza'},
};

/** Normalize a legacy boolean (true=de) or a language/locale string to a supported code. */
export function normLang(lang) {
    if (lang === true)
        return 'de';
    if (!lang || lang === false)
        return 'en';
    const code = String(lang).split(/[_.\-:]/)[0].toLowerCase();
    if (code === 'no' || code === 'nn')
        return 'nb';
    return COMPASS[code] ? code : 'en';
}

/** First non-C system language from GLib, normalized to a supported code. */
export function detectSystemLanguage() {
    for (const lang of GLib.get_language_names()) {
        if (!lang)
            continue;
        if (lang === 'C' || lang === 'POSIX' || lang.startsWith('C.'))
            return 'en';
        return normLang(lang);
    }
    return 'en';
}

/** Config `language` ("system" or an explicit code) -> supported language code. */
export function resolveLanguage(config) {
    const lang = config?.language;
    if (lang && lang !== 'system')
        return normLang(lang);
    return detectSystemLanguage();
}

export function isGerman(config) {
    return resolveLanguage(config) === 'de';
}

const STRINGS = {
    de: {
        myLocation: 'Mein Standort', loading: 'Lade Wetter…', unavailable: 'Wetterdaten nicht verfügbar',
        noLocation: 'Standort in Regenschirm wählen…', gusts: 'Böen', raining: 'Regnet',
        rainSoon: 'Regen in wenigen Min.', rainIn: 'Regen in ca. {m} Min.', untilAbout: 'bis ca. {time}',
        until: 'bis {time}', dryNext2h: 'Trocken (nächste 2 Std.)', warning: 'Wetterwarnung',
        aqiModerate: 'Mäßig', aqiPoor: 'Schlecht', aqiVeryPoor: 'Sehr schlecht', aqiExtreme: 'Extrem schlecht',
        aqhiHigh: 'Hoch', aqhiVeryHigh: 'Sehr hoch',
        stormActive: 'Gewitter in der Nähe', stormSoon: 'Gewitter in wenigen Min.', stormIn: 'Gewitter in ca. {m} Min.',
        pollenMod: 'Mäßig', pollenModHigh: 'Mittel–Hoch', pollenHigh: 'Hoch',
    },
    en: {
        myLocation: 'My location', loading: 'Loading weather…', unavailable: 'Weather data unavailable',
        noLocation: 'Choose a location in Umbrella…', gusts: 'Gusts', raining: 'Raining',
        rainSoon: 'Rain in a few min', rainIn: 'Rain in ~{m} min', untilAbout: 'until ~{time}',
        until: 'until {time}', dryNext2h: 'Dry (next 2 h)', warning: 'Weather warning',
        aqiModerate: 'Moderate', aqiPoor: 'Poor', aqiVeryPoor: 'Very poor', aqiExtreme: 'Extremely poor',
        aqhiHigh: 'High', aqhiVeryHigh: 'Very high',
        stormActive: 'Thunderstorm nearby', stormSoon: 'Thunderstorm in a few min', stormIn: 'Thunderstorm in ~{m} min',
        pollenMod: 'Moderate', pollenModHigh: 'Mod.–High', pollenHigh: 'High',
    },
    es: {
        myLocation: 'Mi ubicación', loading: 'Cargando el tiempo…', unavailable: 'Datos meteorológicos no disponibles',
        noLocation: 'Elige una ubicación en Paraguas…', gusts: 'Ráfagas', raining: 'Lloviendo',
        rainSoon: 'Lluvia en unos minutos', rainIn: 'Lluvia en aprox. {m} min', untilAbout: 'hasta aprox. {time}',
        until: 'hasta {time}', dryNext2h: 'Seco (próximas 2 h)', warning: 'Aviso meteorológico',
        aqiModerate: 'Moderada', aqiPoor: 'Mala', aqiVeryPoor: 'Muy mala', aqiExtreme: 'Extremadamente mala',
        aqhiHigh: 'Alto', aqhiVeryHigh: 'Muy alto',
        stormActive: 'Tormenta cerca', stormSoon: 'Tormenta en unos minutos', stormIn: 'Tormenta en aprox. {m} min',
        pollenMod: 'Moderada', pollenModHigh: 'Moderada–Alta', pollenHigh: 'Alta',
    },
    fr: {
        myLocation: 'Ma position', loading: 'Chargement de la météo…', unavailable: 'Données météo indisponibles',
        noLocation: 'Choisissez un lieu dans Parapluie…', gusts: 'Rafales', raining: 'Il pleut',
        rainSoon: 'Pluie dans quelques minutes', rainIn: 'Pluie dans env. {m} min', untilAbout: 'jusqu’à env. {time}',
        until: 'jusqu’à {time}', dryNext2h: 'Sec (2 prochaines heures)', warning: 'Alerte météo',
        aqiModerate: 'Modérée', aqiPoor: 'Mauvaise', aqiVeryPoor: 'Très mauvaise', aqiExtreme: 'Extrêmement mauvaise',
        aqhiHigh: 'Élevé', aqhiVeryHigh: 'Très élevé',
        stormActive: 'Orage à proximité', stormSoon: 'Orage dans quelques minutes', stormIn: 'Orage dans env. {m} min',
        pollenMod: 'Modéré', pollenModHigh: 'Modéré–Élevé', pollenHigh: 'Élevé',
    },
    sv: {
        myLocation: 'Min plats', loading: 'Laddar väder…', unavailable: 'Väderdata otillgängliga',
        noLocation: 'Välj en plats i Paraply…', gusts: 'Byar', raining: 'Regnar',
        rainSoon: 'Regn om några minuter', rainIn: 'Regn om ca {m} min', untilAbout: 'till ca {time}',
        until: 'till {time}', dryNext2h: 'Torrt (nästa 2 tim)', warning: 'Vädervarning',
        aqiModerate: 'Måttlig', aqiPoor: 'Dålig', aqiVeryPoor: 'Mycket dålig', aqiExtreme: 'Extremt dålig',
        aqhiHigh: 'Hög', aqhiVeryHigh: 'Mycket hög',
        stormActive: 'Åskväder i närheten', stormSoon: 'Åskväder om några minuter', stormIn: 'Åskväder om ca {m} min',
        pollenMod: 'Måttlig', pollenModHigh: 'Måttlig–hög', pollenHigh: 'Hög',
    },
    nb: {
        myLocation: 'Min plassering', loading: 'Laster vær…', unavailable: 'Værdata ikke tilgjengelig',
        noLocation: 'Velg et sted i Paraply…', gusts: 'Vindkast', raining: 'Det regner',
        rainSoon: 'Regn om noen minutter', rainIn: 'Regn om ca. {m} min', untilAbout: 'til ca. {time}',
        until: 'til {time}', dryNext2h: 'Tørt (neste 2 timer)', warning: 'Værvarsel',
        aqiModerate: 'Moderat', aqiPoor: 'Dårlig', aqiVeryPoor: 'Svært dårlig', aqiExtreme: 'Ekstremt dårlig',
        aqhiHigh: 'Høy', aqhiVeryHigh: 'Svært høy',
        stormActive: 'Torden i nærheten', stormSoon: 'Torden om noen minutter', stormIn: 'Torden om ca. {m} min',
        pollenMod: 'Moderat', pollenModHigh: 'Moderat–høy', pollenHigh: 'Høy',
    },
    da: {
        myLocation: 'Min placering', loading: 'Indlæser vejr…', unavailable: 'Vejrdata ikke tilgængelige',
        noLocation: 'Vælg en placering i Paraply…', gusts: 'Stød', raining: 'Det regner',
        rainSoon: 'Regn om få minutter', rainIn: 'Regn om ca. {m} min', untilAbout: 'til ca. {time}',
        until: 'til {time}', dryNext2h: 'Tørt (næste 2 timer)', warning: 'Vejradvarsel',
        aqiModerate: 'Moderat', aqiPoor: 'Dårlig', aqiVeryPoor: 'Meget dårlig', aqiExtreme: 'Ekstremt dårlig',
        aqhiHigh: 'Høj', aqhiVeryHigh: 'Meget høj',
        stormActive: 'Tordenvejr i nærheden', stormSoon: 'Tordenvejr om få minutter', stormIn: 'Tordenvejr om ca. {m} min',
        pollenMod: 'Moderat', pollenModHigh: 'Moderat–høj', pollenHigh: 'Høj',
    },
    fi: {
        myLocation: 'Sijaintini', loading: 'Ladataan säätä…', unavailable: 'Säätiedot eivät ole käytettävissä',
        noLocation: 'Valitse sijainti Sateenvarjossa…', gusts: 'Puuskat', raining: 'Sataa',
        rainSoon: 'Sadetta muutaman minuutin kuluttua', rainIn: 'Sadetta noin {m} minuutin kuluttua', untilAbout: 'noin {time} asti',
        until: 'noin {time} asti', dryNext2h: 'Kuivaa (seuraavat 2 tuntia)', warning: 'Säävaroitus',
        aqiModerate: 'Kohtalainen', aqiPoor: 'Huono', aqiVeryPoor: 'Erittäin huono', aqiExtreme: 'Äärimmäisen huono',
        aqhiHigh: 'Korkea', aqhiVeryHigh: 'Erittäin korkea',
        stormActive: 'Ukkosta lähellä', stormSoon: 'Ukkosta muutaman minuutin kuluttua', stormIn: 'Ukkosta noin {m} minuutin kuluttua',
        pollenMod: 'Kohtalainen', pollenModHigh: 'Kohtalainen–korkea', pollenHigh: 'Korkea',
    },
    pl: {
        myLocation: 'Moja lokalizacja', loading: 'Ładowanie pogody…', unavailable: 'Dane pogodowe niedostępne',
        noLocation: 'Wybierz lokalizację w Parasolu…', gusts: 'Porywy', raining: 'Pada deszcz',
        rainSoon: 'Deszcz za kilka minut', rainIn: 'Deszcz za ok. {m} min', untilAbout: 'do ok. {time}',
        until: 'do {time}', dryNext2h: 'Sucho (najbliższe 2 godz.)', warning: 'Ostrzeżenie pogodowe',
        aqiModerate: 'Umiarkowana', aqiPoor: 'Zła', aqiVeryPoor: 'Bardzo zła', aqiExtreme: 'Skrajnie zła',
        aqhiHigh: 'Wysoki', aqhiVeryHigh: 'Bardzo wysoki',
        stormActive: 'Burza w pobliżu', stormSoon: 'Burza za kilka minut', stormIn: 'Burza za ok. {m} min',
        pollenMod: 'Umiarkowane', pollenModHigh: 'Umiarkowane–wysokie', pollenHigh: 'Wysokie',
    },
};

export function t(key, lang) {
    const table = STRINGS[normLang(lang)];
    return table[key] ?? STRINGS.en[key] ?? key;
}

/** Bright Sky condition key -> SVG file name (no path/extension) under extension icons/. */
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

/** Localized label for a Bright Sky condition key; empty string when unknown. */
export function conditionText(cond, lang) {
    if (!cond)
        return '';
    return CONDITIONS[normLang(lang)][cond] ?? '';
}

function fmtNum(val, dec, lang) {
    const s = val.toFixed(dec);
    return normLang(lang) !== 'en' ? s.replace('.', ',') : s;
}

function convertTemp(celsius, unit) {
    if (unit === 'f')
        return celsius * 9 / 5 + 32;
    if (unit === 'k')
        return celsius + 273.15;
    return celsius;
}

/** Celsius -> hero temperature with the configured unit and decimal comma for non-English locales. */
export function formatHeroTemp(celsius, unit, lang) {
    if (typeof celsius !== 'number' || Number.isNaN(celsius))
        return '–';
    const v = convertTemp(celsius, unit);
    const suffix = unit === 'f' ? '°F' : unit === 'k' ? 'K' : '°C';
    return `${fmtNum(v, 1, lang)} ${suffix}`;
}

/** Rounded whole-degree temperature; Kelvin keeps its unit, Celsius/Fahrenheit use °. */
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

export function compass(deg, lang) {
    if (typeof deg !== 'number' || Number.isNaN(deg))
        return '';
    const idx = Math.round((((deg % 360) + 360) % 360) / 45) % 8;
    return COMPASS[normLang(lang)][idx];
}

export function formatWindSpeed(kmh, unit, lang) {
    switch (unit) {
    case 'ms': return `${fmtNum(kmh / 3.6, 1, lang)} m/s`;
    case 'mph': return `${Math.round(kmh * 0.621371)} mph`;
    case 'kn': return `${Math.round(kmh / 1.852)} kn`;
    case 'bft': return `${beaufort(kmh)} Bft`;
    default: return `${Math.round(kmh)} km/h`;
    }
}

/** Shows gusts instead of average wind when they are strong (>=40 km/h and +10 over mean). */
export function formatWindSummary(speedKmh, dirDeg, gustKmh, unit, lang) {
    if (typeof gustKmh === 'number' && !Number.isNaN(gustKmh) &&
        gustKmh >= 40 && (typeof speedKmh !== 'number' || gustKmh >= speedKmh + 10))
        return `${t('gusts', lang)} ${formatWindSpeed(gustKmh, unit, lang)}`;
    if (typeof speedKmh !== 'number' || Number.isNaN(speedKmh))
        return '';
    const dir = compass(dirDeg, lang);
    const speed = formatWindSpeed(speedKmh, unit, lang);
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

/** Epoch ms -> local HH:mm or h:mm AM/PM using GNOME's clock-format setting. */
export function formatClock(ms, twelveHour = systemClock12h()) {
    const d = new Date(ms);
    const h = d.getHours();
    const mm = String(d.getMinutes()).padStart(2, '0');
    if (twelveHour)
        return `${h % 12 || 12}:${mm} ${h < 12 ? 'AM' : 'PM'}`;
    return `${String(h).padStart(2, '0')}:${mm}`;
}

/** "until 18:00", prefixed with the weekday when the warning expires on another day. */
export function formatAlertExpiry(expiresIso, nowMs, lang, twelveHour = systemClock12h()) {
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
        : `${WEEKDAYS[normLang(lang)][exp.getDay()]} ${clock}`;
    return t('until', lang).replace('{time}', timeStr);
}

/** Sorts `hourly_5h` by timestamp and keeps at most 5 slots in [now, now+24h] for the grid. */
export function buildHourlyView(records, nowMs) {
    if (!Array.isArray(records) || records.length === 0)
        return {slots: []};

    const parsed = [];
    for (const r of records) {
        const ms = Date.parse(r?.timestamp ?? '');
        if (!Number.isNaN(ms))
            parsed.push({ms, r});
    }
    parsed.sort((a, b) => a.ms - b.ms);

    const end24 = nowMs + 24 * 60 * 60 * 1000;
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

    return {slots};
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

/**
 * Picks the most important active alert: civil-protection alerts outrank
 * provider warnings, then severity decides; expired alerts are ignored.
 */
export function pickTopAlert(alertsResp, nowMs, lang) {
    const list = alertsResp?.alerts;
    if (!Array.isArray(list) || list.length === 0)
        return null;

    const active = list.filter(a => {
        if (!a || typeof a !== 'object')
            return false;
        if (!a.expires)
            return true;
        const exp = Date.parse(a.expires);
        return Number.isNaN(exp) || exp > nowMs;
    });
    if (active.length === 0)
        return null;

    // Civil warnings outrank provider warnings, then severity within each group.
    const weight = a => (a.civil ? 10 : 0) + severityRank(a.severity);
    active.sort((a, b) => weight(b) - weight(a));
    const top = active[0];
    const title = (normLang(lang) === 'de' ? (top.event_de || top.event_en || top.headline_de || top.headline_en)
        : (top.event_en || top.event_de || top.headline_en || top.headline_de)) || t('warning', lang);
    const until = formatAlertExpiry(top.expires, nowMs, lang);
    const severity = ['minor', 'moderate', 'severe', 'extreme'].includes(top.severity)
        ? top.severity
        : 'minor';
    return {
        title,
        until,
        severity,
        civil: !!top.civil,
        extraCount: active.length - 1,
    };
}

/** Shift a relative "in N min" nowcast forward as the clock advances between snapshots. */
export function ageNowcast(nc, updatedMs, nowMs) {
    if (!nc)
        return null;
    if (typeof nc.starts_in_min !== 'number' || typeof updatedMs !== 'number' || Number.isNaN(updatedMs))
        return nc;
    const elapsedMin = Math.floor(Math.max(0, nowMs - updatedMs) / 60000);
    return {...nc, starts_in_min: Math.max(0, nc.starts_in_min - elapsedMin)};
}

/** Rain nowcast -> {active, text}, or null once ends_at_ms has passed. */
export function formatNowcast(nc, lang, nowMs = null) {
    if (!nc)
        return null;
    if (typeof nowMs === 'number' && typeof nc.ends_at_ms === 'number' && nc.ends_at_ms <= nowMs)
        return null;
    if (nc.state === 'dry')
        return {active: false, text: t('dryNext2h', lang)};

    let head;
    if (nc.state === 'raining')
        head = t('raining', lang);
    else if ((nc.starts_in_min ?? 0) <= 5)
        head = t('rainSoon', lang);
    else
        head = t('rainIn', lang).replace('{m}', String(nc.starts_in_min));

    if (nc.ends_at_ms) {
        const tail = t('untilAbout', lang).replace('{time}', formatClock(nc.ends_at_ms));
        return {active: true, text: `${head} · ${tail}`};
    }
    return {active: true, text: head};
}

/** Thunderstorm nowcast -> text, or null once ends_at_ms has passed. */
export function formatStormNowcast(nc, lang, nowMs = null) {
    if (!nc)
        return null;
    if (typeof nowMs === 'number' && typeof nc.ends_at_ms === 'number' && nc.ends_at_ms <= nowMs)
        return null;
    const head = nc.state === 'active'
        ? t('stormActive', lang)
        : (nc.starts_in_min ?? 0) <= 5
            ? t('stormSoon', lang)
            : t('stormIn', lang).replace('{m}', String(nc.starts_in_min));
    if (nc.ends_at_ms) {
        const tail = t('untilAbout', lang).replace('{time}', formatClock(nc.ends_at_ms));
        return `${head} · ${tail}`;
    }
    return head;
}

const POLLEN_NAMES = {
    Hasel: {en: 'Hazel', de: 'Hasel', es: 'Avellano', fr: 'Noisetier', sv: 'Hassel', nb: 'Hassel', da: 'Hassel', fi: 'Pähkinä', pl: 'Leszczyna'},
    Erle: {en: 'Alder', de: 'Erle', es: 'Aliso', fr: 'Aulne', sv: 'Al', nb: 'Or', da: 'El', fi: 'Leppä', pl: 'Olcha'},
    Esche: {en: 'Ash', de: 'Esche', es: 'Fresno', fr: 'Frêne', sv: 'Ask', nb: 'Ask', da: 'Ask', fi: 'Saarni', pl: 'Jesion'},
    Birke: {en: 'Birch', de: 'Birke', es: 'Abedul', fr: 'Bouleau', sv: 'Björk', nb: 'Bjørk', da: 'Birk', fi: 'Koivu', pl: 'Brzoza'},
    Graeser: {en: 'Grasses', de: 'Gräser', es: 'Gramíneas', fr: 'Graminées', sv: 'Gräs', nb: 'Gress', da: 'Græs', fi: 'Heinäkasvit', pl: 'Trawy'},
    Roggen: {en: 'Rye', de: 'Roggen', es: 'Centeno', fr: 'Seigle', sv: 'Råg', nb: 'Rug', da: 'Rug', fi: 'Ruis', pl: 'Żyto'},
    Beifuss: {en: 'Mugwort', de: 'Beifuß', es: 'Artemisa', fr: 'Armoise', sv: 'Gråbo', nb: 'Burot', da: 'Bynke', fi: 'Pujo', pl: 'Bylica'},
    Ambrosia: {en: 'Ragweed', de: 'Ambrosia', es: 'Ambrosía', fr: 'Ambroisie', sv: 'Ambrosia', nb: 'Ambrosia', da: 'Ambrosia', fi: 'Tuoksukki', pl: 'Ambrozja'},
    Buche: {en: 'Beech', de: 'Buche', es: 'Haya', fr: 'Hêtre', sv: 'Bok', nb: 'Bøk', da: 'Bøg', fi: 'Pyökki', pl: 'Buk'},
    Eiche: {en: 'Oak', de: 'Eiche', es: 'Roble', fr: 'Chêne', sv: 'Ek', nb: 'Eik', da: 'Eg', fi: 'Tammi', pl: 'Dąb'},
};

/** Pollen report -> badge {text, level} for moderate+ levels, or null. */
export function formatPollenBadge(pollen, lang) {
    if (!pollen || typeof pollen.kind !== 'string')
        return null;
    let lvlKey;
    let level;
    switch (pollen.level) {
    case 'high':
        lvlKey = 'pollenHigh';
        level = 'danger';
        break;
    case 'moderate-high':
        lvlKey = 'pollenModHigh';
        level = 'high';
        break;
    case 'moderate':
        lvlKey = 'pollenMod';
        level = 'warn';
        break;
    default:
        return null;
    }
    const names = POLLEN_NAMES[pollen.kind];
    const name = names?.[normLang(lang)] ?? names?.en ?? pollen.kind;
    return {text: `${name} · ${t(lvlKey, lang)}`, level};
}

/**
 * Contextual footer: next sun event (nothing after sunset), UV 3 or above
 * (`>= 3`), AQI above 40 (strict `> 40`) and pollen badge; null when nothing
 * qualifies.
 */
export function buildMetaLine(snapshot, nowMs, lang) {
    let sun = null;
    const riseMs = snapshot?.sun?.sunrise ? Date.parse(snapshot.sun.sunrise) : NaN;
    const setMs = snapshot?.sun?.sunset ? Date.parse(snapshot.sun.sunset) : NaN;
    if (!Number.isNaN(riseMs) && nowMs < riseMs)
        sun = {icon: 'daytime-sunrise-symbolic', text: `↑ ${formatClock(riseMs)}`};
    else if (!Number.isNaN(setMs) && nowMs < setMs)
        sun = {icon: 'daytime-sunset-symbolic', text: `↓ ${formatClock(setMs)}`};
    // After sunset both of today's events are past; hide instead of showing
    // this morning's sunrise as if it were upcoming.

    let uv = null;
    const curUv = typeof snapshot?.uv_current === 'number' && !Number.isNaN(snapshot.uv_current)
        ? Math.round(snapshot.uv_current) : null;
    const peakUv = typeof snapshot?.uv_peak === 'number' && !Number.isNaN(snapshot.uv_peak)
        ? Math.round(snapshot.uv_peak) : null;
    const beforeSunset = !Number.isNaN(setMs)
        ? nowMs < setMs
        : new Date(nowMs).getHours() < 18;
    if (curUv !== null && curUv >= 3) {
        const level = curUv >= 8 ? 'danger' : curUv >= 6 ? 'high' : 'warn';
        uv = {text: `UV ${curUv}`, level};
    } else if (beforeSunset && peakUv !== null && peakUv >= 3) {
        const level = peakUv >= 8 ? 'danger' : peakUv >= 6 ? 'high' : 'warn';
        uv = {text: `UV Max ${peakUv}`, level};
    }

    let aqi = null;
    const rawAqhi = snapshot?.aqhi;
    const rawAqi = snapshot?.aqi;
    if (typeof rawAqhi === 'number' && Number.isFinite(rawAqhi) && rawAqhi >= 0) {
        if (rawAqhi >= 3.5) {
            const num = rawAqhi > 10 ? '10+' : String(Math.round(Math.max(1, rawAqhi)));
            let bandKey;
            let level;
            if (rawAqhi < 6.5) {
                bandKey = 'aqiModerate';
                level = 'warn';
            } else if (rawAqhi <= 10) {
                bandKey = 'aqhiHigh';
                level = 'high';
            } else {
                bandKey = 'aqhiVeryHigh';
                level = 'danger';
            }
            aqi = {text: `AQHI ${num} · ${t(bandKey, lang)}`, level};
        }
    } else if (typeof rawAqi === 'number' && !Number.isNaN(rawAqi)) {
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
            aqi = {text: `AQI ${v} · ${t(bandKey, lang)}`, level};
        }
    }

    const pollen = formatPollenBadge(snapshot?.pollen, lang);
    if (!sun && !uv && !aqi && !pollen)
        return null;
    return {sun, uv, aqi, pollen};
}
