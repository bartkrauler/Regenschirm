/* Run with: gjs -m tests/weather_logic_test.js
 * Covers the GNOME Shell widget's formatting of the Rust WidgetSnapshot.
 */

import {
    ageNowcast,
    beaufort,
    buildHourlyView,
    buildMetaLine,
    compass,
    conditionText,
    formatAlertExpiry,
    formatClock,
    formatHeroTemp,
    formatNowcast,
    formatPollenBadge,
    formatShortTemp,
    formatStormNowcast,
    formatWindSummary,
    isGerman,
    normLang,
    pickTopAlert,
    resolveLanguage,
    t as trKey,
    weatherBgClass,
    weatherIcon,
} from '../data/gnome-shell-extension/weatherLogic.js';

function assert(cond, msg) {
    if (!cond)
        throw new Error(msg);
}

// Language / localization helpers
assert(isGerman({language: 'de'}) && !isGerman({language: 'en'}), 'language switch');
assert(resolveLanguage({language: 'fr'}) === 'fr' && resolveLanguage({language: 'es'}) === 'es', 'languages resolve');
assert(resolveLanguage({language: 'no_NO'}) === 'nb' && normLang('pl_PL') === 'pl' && normLang(true) === 'de' && normLang(false) === 'en', 'locale normalization');
assert(trKey('gusts', 'pl') === 'Porywy' && trKey('raining', 'fi') === 'Sataa', 'translated strings');
assert(conditionText('rain', 'es') === 'Lluvia' && conditionText('snow', 'da') === 'Sne', 'translated conditions');
assert(compass(90, 'fi') === 'I' && compass(270, 'pl') === 'Z' && compass(45, 'sv') === 'NO', 'translated compass');
assert(weatherIcon('rain') === 'regenschirm-rain', 'flat weather icon file');
assert(weatherIcon('clear-night') === 'regenschirm-clear-night', 'flat night icon file');
assert(weatherBgClass('thunderstorm') === 'regenschirm-bg-storm', 'flat storm background');
assert(weatherBgClass('partly-cloudy-day') === 'regenschirm-bg-clear-day', 'day tint');
assert(formatHeroTemp(2.5, 'c', 'de') === '2,5 °C' && formatHeroTemp(2.5, 'f', 'en') === '36.5 °F', 'hero temperature units');
assert(formatShortTemp(2.5, 'c') === '3°' && formatShortTemp(2.5, 'k') === '276 K', 'short temperatures');

assert(formatWindSummary(20, 90, 45, 'kmh', false) === 'Gusts 45 km/h',
    'a much stronger gust replaces the average wind');
assert(formatWindSummary(20, 90, 25, 'kmh', false) === 'E 20 km/h',
    'ordinary wind shows direction and speed');

// Clock and alert validity
const sixPm = new Date(2026, 10, 23, 18, 5).getTime();
assert(formatClock(sixPm, false) === '18:05', '24-hour clock');
assert(formatClock(sixPm, true) === '6:05 PM', '12-hour clock');
assert(formatClock(new Date(2026, 10, 23, 0, 5).getTime(), true) === '12:05 AM', 'midnight is 12 AM');
assert(formatClock(new Date(2026, 10, 23, 12, 0).getTime(), true) === '12:00 PM', 'noon is 12 PM');

const alertNow = new Date(2026, 10, 23, 12, 0).getTime();
assert(formatAlertExpiry(new Date(2026, 10, 23, 18, 0).toISOString(), alertNow, false, false) === 'until 18:00',
    'same-day alert expiry');
assert(formatAlertExpiry(new Date(2026, 10, 24, 18, 0).toISOString(), alertNow, false, false) === 'until Tue 18:00',
    'next-day alert expiry');

// Snapshot alerts: expiry filtering and civil-vs-provider ranking.
const now = Date.parse('2026-11-23T00:35:00+01:00');
const alertsSnapshot = {
    alerts: [
        {id: 1, severity: 'minor', expires: '2026-11-22T00:00:00Z', event_en: 'Expired'},
        {id: 2, severity: 'severe', expires: '2026-11-24T00:00:00Z', event_en: 'Active'},
        null,
    ],
};
const top = {
    alerts: [
        {severity: 'extreme', expires: '2026-11-24T00:00:00Z', event_en: 'Provider warning'},
        {severity: 'minor', expires: '2026-11-24T00:00:00Z', event_en: 'Civil warning', civil: true},
    ],
};

assert(pickTopAlert(alertsSnapshot, now, false)?.title === 'Active', 'expired alert filtered, null entry skipped');
assert(pickTopAlert(top, now, false)?.civil && pickTopAlert(top, now, false)?.title === 'Civil warning',
    'civil warning outranks provider warnings');
assert(pickTopAlert(alertsSnapshot, now, false)?.severity === 'severe',
    'severity class must survive ranking');
assert(pickTopAlert({alerts: {not: 'an array'}}, now, false) === null, 'malformed alert list is ignored');
assert(pickTopAlert({alerts: [null, {severity: 'minor', event_en: 'ok'}]}, Date.now(), false)?.title === 'ok',
    'null alert entry is skipped');
assert(pickTopAlert({alerts: [{severity: 'minor', expires: '2026-11-24T00:00:00Z', event_en: 'A'}]}, now, false)?.extraCount === 0,
    'single alert has no extra count');
assert(pickTopAlert({alerts: [
    {severity: 'minor', expires: '2026-11-24T00:00:00Z', event_en: 'A'},
    {severity: 'moderate', expires: '2026-11-24T00:00:00Z', event_en: 'B'},
]}, now, false)?.title === 'B', 'higher severity wins within a group');

// Hourly forecast slots from snapshot.hourly_5h
const hourly = buildHourlyView([
    {timestamp: '2026-11-23T00:00:00+01:00', temperature: 1, icon: 'rain', precipitation_probability: 30},
    {timestamp: '2026-11-23T02:00:00+01:00', temperature: 3, icon: 'clear-day', precipitation_probability: 0},
], now);
assert(hourly.slots.length === 1, `expected 1 future slot, got ${hourly.slots.length}`);
assert(hourly.slots[0].precipProb === null, '0 % probability is hidden');
assert(hourly.slots[0].icon === 'regenschirm-clear-day', 'slot icon uses flat file');

const sparse = buildHourlyView([
    {timestamp: '2026-11-23T01:35:00+01:00', temperature: 1, icon: 'rain', precipitation_probability: 30},
    {timestamp: '2026-11-24T01:35:00+01:00', temperature: 3, icon: 'clear-day', precipitation_probability: 0},
], now);
assert(sparse.slots.length === 1, `expected only the 1-hour slot, got ${sparse.slots.length}`);
assert(buildHourlyView([null, {timestamp: 'bad'}, {timestamp: '2026-11-23T02:00:00+01:00', temperature: 2, icon: 'fog'}], now)
    .slots.length === 1, 'malformed hourly entries are skipped without throwing');
assert(buildHourlyView(null, now).slots.length === 0, 'missing hourly array');

// Nowcast formatting and aging (snapshot fields use snake_case)
const rainStart = {
    state: 'starting',
    starts_in_min: 5,
    ends_at_ms: Date.parse('2026-11-23T01:10:00+01:00'),
};
const rainFmt = formatNowcast(rainStart, false);
assert(rainFmt?.active && rainFmt.text.includes('few min'), `unexpected rain text ${JSON.stringify(rainFmt)}`);
assert(formatNowcast({state: 'dry'}, false).active === false, 'dry must not show as active rain');
assert(formatNowcast({state: 'raining', ends_at_ms: Date.parse('2026-11-23T01:00:00+01:00')}, false)
    .text.includes('Raining'), 'raining text');
assert(formatNowcast({state: 'starting', starts_in_min: 20}, false).text.includes('20 min'), 'rain in 20 min');
assert(formatNowcast({state: 'starting', starts_in_min: 10, ends_at_ms: 1}, false, 2) === null,
    'ended rain window hides on the next render');
assert(formatNowcast({state: 'raining', ends_at_ms: 1}, false, 2) === null,
    'rain that ended is hidden instead of claiming a dry two-hour window');
assert(ageNowcast(null, 0, 1000) === null, 'missing nowcast stays null');
assert(ageNowcast(rainStart, 1000, 1000).starts_in_min === 5, 'fresh nowcast keeps its minutes');
assert(ageNowcast(rainStart, 1000, 1000 + 3 * 60000).starts_in_min === 2, 'nowcast counts down');
assert(ageNowcast(rainStart, 1000, 1000 + 20 * 60000).starts_in_min === 0, 'nowcast clamps at zero');

const stormNow = Date.parse('2026-11-29T14:00:00Z');
const stormSoon = {state: 'starting', starts_in_min: 5, ends_at_ms: stormNow + 30 * 60000};
assert(formatStormNowcast(stormSoon, false).includes('few min'), 'soon storm text');
const stormLater = {state: 'starting', starts_in_min: 20, ends_at_ms: null};
assert(formatStormNowcast(stormLater, false).includes('20 min'), 'formatted storm nowcast');
assert(formatStormNowcast({state: 'active', starts_in_min: null, ends_at_ms: null}, false) === 'Thunderstorm nearby',
    'active storm text');
assert(formatStormNowcast({state: 'active', starts_in_min: null, ends_at_ms: 1}, false, 2) === null,
    'storm that ended is hidden');
assert(formatStormNowcast({state: 'starting', starts_in_min: 10, ends_at_ms: 1}, false, 2) === null,
    'approaching storm whose window ended is hidden');
assert(formatStormNowcast(null, false) === null, 'no storm hides');

// Footer meta: sun, UV, AQI, pollen
const evening = buildMetaLine({
    sun: {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
    uv_current: null, uv_peak: null, aqi: null, pollen: null,
}, Date.parse('2026-11-23T22:00:00+01:00'), false);
assert(evening === null, 'past sunrise must be hidden, not shown as upcoming');

const sunriseMeta = buildMetaLine({
    sun: {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
}, Date.parse('2026-11-23T06:00:00+01:00'), false);
assert(sunriseMeta?.sun?.icon === 'daytime-sunrise-symbolic', 'sun icon');
assert(sunriseMeta?.sun?.text.startsWith('↑'), 'upcoming sunrise arrow');
const sunsetMeta = buildMetaLine({
    sun: {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
}, Date.parse('2026-11-23T12:00:00+01:00'), false);
assert(sunsetMeta?.sun?.text.startsWith('↓'), 'upcoming sunset arrow');

const morningMeta = buildMetaLine({
    sun: {sunrise: '2026-06-21T04:45:00+02:00', sunset: '2026-06-21T21:30:00+02:00'},
    uv_current: 1, uv_peak: 7,
}, Date.parse('2026-06-21T07:00:00+02:00'), false);
assert(morningMeta?.uv?.text === 'UV Max 7', `expected UV Max 7 badge, got ${JSON.stringify(morningMeta)}`);
const noonMeta = buildMetaLine({
    sun: {sunrise: '2026-06-21T04:45:00+02:00', sunset: '2026-06-21T21:30:00+02:00'},
    uv_current: 8.2, uv_peak: 7,
}, Date.parse('2026-06-21T13:00:00+02:00'), false);
assert(noonMeta?.uv?.text === 'UV 8' && noonMeta.uv.level === 'danger', 'current UV wins as danger');
const nightNoSun = buildMetaLine({
    sun: {},
    uv_current: 0, uv_peak: 7,
}, new Date(2026, 5, 21, 22, 30).getTime(), false);
assert(nightNoSun === null, `nighttime fallback without sun data must stay hidden, got ${JSON.stringify(nightNoSun)}`);
assert(buildMetaLine({sun: {sunrise: 'bad', sunset: 'also-bad'}, uv_peak: 7},
    new Date(2026, 5, 21, 22, 30).getTime(), false) === null,
    'malformed sun stamps hide instead of throwing');

const aqiModerate = buildMetaLine({sun: {}, aqi: 52}, Date.now(), false);
assert(aqiModerate?.aqi?.text === 'AQI 52 · Moderate' && aqiModerate.aqi.level === 'warn', 'moderate AQI badge');
assert(buildMetaLine({sun: {}, aqi: 40}, Date.now(), false) === null, 'AQI at 40 stays hidden');
const aqiBad = buildMetaLine({sun: {}, aqi: 91}, Date.now(), false);
assert(aqiBad?.aqi?.text === 'AQI 91 · Very poor' && aqiBad.aqi.level === 'danger', 'very poor AQI badge');

assert(buildMetaLine({sun: {}, aqi: 15, aqhi: 2.3}, Date.now(), false) === null,
    'low AQHI stays hidden and ignores synthetic AQI');
const aqhiMod = buildMetaLine({sun: {}, aqi: 50, aqhi: 3.5}, Date.now(), false);
assert(aqhiMod?.aqi?.text === 'AQHI 4 · Moderate' && aqhiMod.aqi.level === 'warn', 'moderate AQHI badge');
const aqhiHigh = buildMetaLine({sun: {}, aqi: 75, aqhi: 8.4}, Date.now(), false);
assert(aqhiHigh?.aqi?.text === 'AQHI 8 · High' && aqhiHigh.aqi.level === 'high', 'high AQHI badge');
const aqhiVeryHigh = buildMetaLine({sun: {}, aqi: 105, aqhi: 11.2}, Date.now(), false);
assert(aqhiVeryHigh?.aqi?.text === 'AQHI 10+ · Very high' && aqhiVeryHigh.aqi.level === 'danger',
    'very high AQHI badge');
const aqhiFr = buildMetaLine({sun: {}, aqi: 105, aqhi: 11.2}, Date.now(), 'fr');
assert(aqhiFr?.aqi?.text === 'AQHI 10+ · Très élevé', 'French AQHI badge');

assert(formatPollenBadge({kind: 'Birke', level: 'moderate-high'}, true)?.text === 'Birke · Mittel–Hoch',
    'German pollen badge');
const ragweed = formatPollenBadge({kind: 'Ambrosia', level: 'high'}, false);
assert(ragweed?.text === 'Ragweed · High' && ragweed.level === 'danger', `unexpected ragweed ${JSON.stringify(ragweed)}`);
const birchEn = formatPollenBadge({kind: 'Birke', level: 'moderate'}, false);
assert(birchEn?.text === 'Birch · Moderate' && birchEn.level === 'warn', 'English moderate pollen');
assert(formatPollenBadge({kind: 'Birke', level: 'low'}, true) === null, 'unknown pollen level is hidden');
assert(formatPollenBadge(null, true) === null, 'missing pollen badge is hidden');
const pollenMeta = buildMetaLine({sun: {}, pollen: {kind: 'Birke', level: 'moderate-high'}}, Date.now(), true);
assert(pollenMeta?.pollen?.text === 'Birke · Mittel–Hoch', 'meta line includes pollen badge');

// Non-DWD provider snapshot with warnings and rain nowcast.
const geoNow = Date.parse('2026-12-13T14:10:00+01:00');
const geoSnapshot = {
    provider: 'geosphere',
    place: 'Wien',
    updated_ms: geoNow,
    current: {
        timestamp: '2026-12-13T14:00:00+01:00',
        temperature: 1.8,
        icon: 'snow',
        condition: 'snow',
        wind_speed: 10.0,
        wind_direction: 45.0,
        wind_gust: 20.0,
    },
    tmin_24h: -0.2,
    tmax_24h: 0.4,
    hourly_5h: [
        {timestamp: '2026-12-13T15:00:00+01:00', temperature: 0.4, icon: 'snow', condition: 'snow', precipitation_probability: null},
    ],
    alerts: [{
        severity: 'moderate',
        expires: '2026-12-13T18:00:00+01:00',
        event_de: 'Schneefall',
        event_en: 'Snowfall',
        headline_de: 'Schneefall',
        headline_en: 'Snowfall',
        civil: false,
    }],
    rain_nowcast: {state: 'starting', starts_in_min: 10, ends_at_ms: Date.parse('2026-12-13T14:40:00+01:00')},
    storm_nowcast: null,
    sun: {sunrise: '2026-12-13T07:35:00+01:00', sunset: '2026-12-13T16:00:00+01:00'},
    uv_current: null,
    uv_peak: null,
    aqi: null,
    pollen: null,
};
assert(geoSnapshot.provider === 'geosphere' && geoSnapshot.place === 'Wien', 'non-DWD snapshot metadata');
const geoAlert = pickTopAlert(geoSnapshot, geoNow, false);
assert(geoAlert?.title === 'Snowfall' && !geoAlert.civil && geoAlert.severity === 'moderate',
    `non-DWD warning lost: ${JSON.stringify(geoAlert)}`);
const geoRain = formatNowcast(ageNowcast(geoSnapshot.rain_nowcast, geoSnapshot.updated_ms, geoNow), false, geoNow);
assert(geoRain?.active && geoRain.text.includes('10 min'), `non-DWD rain nowcast lost: ${JSON.stringify(geoRain)}`);
assert(buildHourlyView(geoSnapshot.hourly_5h, geoNow).slots.length === 1, 'non-DWD hourly slots');
assert(buildMetaLine(geoSnapshot, geoNow, false)?.sun?.text.startsWith('↓'), 'non-DWD sunset');
assert(formatWindSummary(geoSnapshot.current.wind_speed, geoSnapshot.current.wind_direction,
    geoSnapshot.current.wind_gust, 'kmh', false) === 'NE 10 km/h', 'non-DWD wind summary');

// Shared unit tables stay aligned with crates/regenschirm-core/src/units.rs.
assert(beaufort(0) === 0 && beaufort(1) === 1 && beaufort(12) === 3 && beaufort(118) === 12,
    'Beaufort limits must match crates/regenschirm-core/src/units.rs');
assert(beaufort(3.6 * 0.2) === 0 && beaufort(3.6 * 32.6) === 11, 'Beaufort edges must match crates/regenschirm-core/src/units.rs');

print('weatherLogic: all checks passed');
