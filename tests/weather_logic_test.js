/* Run with: gjs -m tests/weather_logic_test.js
 * Covers the shell widget's copied weather logic; the Rust twin is tested in
 * src/radar.rs and src/ui/daily.rs.
 */

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {
    POLLEN_REGIONS,
    RAIN_THRESHOLD,
    UV_STATIONS,
    arsFromWarnCell,
    beaufort,
    buildHourlyView,
    buildMetaLine,
    civilAlertsFromDashboard,
    decodeRadarNowcast,
    decodeStormNowcast,
    formatAlertExpiry,
    formatClock,
    formatNowcast,
    formatStormNowcast,
    formatWindSummary,
    inflateZlib,
    isGerman,
    pickPollenBadge,
    pickTopAlert,
    pickUvPeak,
    weatherBgClass,
    weatherIcon,
} from '../data/gnome-shell-extension/weatherLogic.js';

function assert(cond, msg) {
    if (!cond)
        throw new Error(msg);
}

function fixture(name) {
    const path = GLib.build_filenamev([GLib.get_current_dir(), 'tests', 'fixtures', name]);
    const [ok, bytes] = Gio.File.new_for_path(path).load_contents(null);
    assert(ok, `cannot read ${path}`);
    return JSON.parse(new TextDecoder().decode(bytes));
}

const radar = fixture('radar_small.json');
const now = Date.parse('2026-11-23T00:35:00+01:00');
const radarNow = Date.parse('2026-11-22T23:35:00+01:00');
const nc = decodeRadarNowcast(radar, radarNow);
assert(nc && nc.state === 'dry', `expected a dry nowcast, got ${JSON.stringify(nc)}`);
assert(formatNowcast(nc, false).active === false, 'dry must not show as active rain');
assert(decodeRadarNowcast(radar, now) === null, 'one hour of dry data must not claim two dry hours');
const gapped = {...radar, radar: radar.radar.filter((_, i) => i !== 12)};
assert(decodeRadarNowcast(gapped, radarNow) === null, 'a frame gap must not claim two dry hours');
assert(decodeRadarNowcast(radar, Date.parse('2026-11-23T03:00:00+01:00')) === null,
    'stale radar must not produce a nowcast');

// Bright Sky ends the frames 2 h after its newest run, and that run is a few
// minutes old: 9 minutes in, the forecast ends 9 minutes short of "now + 2 h".
const lateNc = decodeRadarNowcast(radar, Date.parse('2026-11-22T23:44:00+01:00'));
assert(lateNc && lateNc.state === 'dry', `a 9-minute-old run must still count as covered, got ${JSON.stringify(lateNc)}`);

const alerts = {
    alerts: [
        {id: 1, severity: 'minor', expires: '2026-11-22T00:00:00Z', event_en: 'Expired'},
        {id: 2, severity: 'severe', expires: '2026-11-24T00:00:00Z', event_en: 'Active'},
    ],
};
const top = pickTopAlert(alerts, now, false);
assert(top && top.title === 'Active', `unexpected top alert ${JSON.stringify(top)}`);
assert(top.severity === 'severe', 'severity class must survive ranking');

const hourly = buildHourlyView([
    {timestamp: '2026-11-23T00:00:00+01:00', temperature: 1, icon: 'rain', precipitation_probability: 30},
    {timestamp: '2026-11-23T02:00:00+01:00', temperature: 3, icon: 'clear-day', precipitation_probability: 0},
], now);
assert(hourly.slots.length === 1, `expected 1 future slot, got ${hourly.slots.length}`);
assert(hourly.slots[0].precipProb === null, '0 % probability is hidden');

const sparse = buildHourlyView([
    {timestamp: '2026-11-23T01:35:00+01:00', temperature: 1, icon: 'rain', precipitation_probability: 30},
    {timestamp: '2026-11-24T01:35:00+01:00', temperature: 3, icon: 'clear-day', precipitation_probability: 0},
], now);
assert(sparse.slots.length === 1, `expected only the 1-hour slot, got ${sparse.slots.length}`);

// A bbox far larger than any real grid must be rejected before inflating.
const bomb = {...radar, bbox: [0, 0, 100_000, 100_000]};
assert(decodeRadarNowcast(bomb, now) === null, 'oversized bbox must be rejected');

// An in-range bbox must not inflate past its own grid either.
const zeros = GLib.base64_decode('eNpjYBgFo2AUjIJRMApGwVAHAAfQAAE=');
let threw = false;
try {
    inflateZlib(zeros, 882);
} catch {
    threw = true;
}
assert(threw, 'inflate must stop one byte past the grid');

// After sunset the footer must not claim this morning's sunrise is next.
const evening = buildMetaLine(
    {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
    null,
    Date.parse('2026-11-23T22:00:00+01:00'),
    false
);
assert(evening === null, 'past sunrise must be hidden, not shown as upcoming');

// Local-time constructor: the expected text must not depend on the time zone.
const sixPm = new Date(2026, 10, 23, 18, 5).getTime();
assert(formatClock(sixPm, false) === '18:05', '24-hour clock');
assert(formatClock(sixPm, true) === '6:05 PM', '12-hour clock');
assert(formatClock(new Date(2026, 10, 23, 0, 5).getTime(), true) === '12:05 AM', 'midnight is 12 AM');
assert(formatClock(new Date(2026, 10, 23, 12, 0).getTime(), true) === '12:00 PM', 'noon is 12 PM');

assert(RAIN_THRESHOLD === 2, 'threshold must match src/radar.rs');
assert(isGerman({language: 'de'}) && !isGerman({language: 'en'}), 'language switch');
assert(weatherIcon('rain') === 'regenschirm-rain', 'flat weather icon file');
assert(weatherIcon('clear-night') === 'regenschirm-clear-night', 'flat night icon file');
assert(weatherBgClass('thunderstorm') === 'regenschirm-bg-storm', 'flat storm background');
assert(weatherBgClass('partly-cloudy-day') === 'regenschirm-bg-clear-day', 'day tint');

const sunriseMeta = buildMetaLine(
    {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
    null,
    Date.parse('2026-11-23T06:00:00+01:00'),
    false
);
assert(sunriseMeta?.sun?.icon === 'daytime-sunrise-symbolic', 'sun icon');
assert(sunriseMeta?.sun?.text.startsWith('↑'), 'upcoming sunrise arrow');
const sunsetMeta = buildMetaLine(
    {sunrise: '2026-11-23T07:30:00+01:00', sunset: '2026-11-23T16:30:00+01:00'},
    null,
    Date.parse('2026-11-23T12:00:00+01:00'),
    false
);
assert(sunsetMeta?.sun?.text.startsWith('↓'), 'upcoming sunset arrow');

// DWD UV peak priority and daytime badge
const uvi = fixture('uvi.json');
const berlinUviDay = Date.parse(`${uvi.forecast_day}T10:00:00+01:00`);
assert(pickUvPeak(uvi, {hourly: {uv_index: [1, 8]}}, 52.52, 13.405, berlinUviDay) ===
    uvi.content.find(c => c.city === 'Berlin').forecast.today, 'DWD UV must win inside Germany');
const shiftedUvi = {
    forecast_day: '2026-06-21',
    content: [{city: 'Berlin', forecast: {today: 2, tomorrow: 7, dayafter_to: 4}}],
};
const june22Morning = new Date(2026, 5, 22, 6, 30).getTime();
assert(pickUvPeak(shiftedUvi, null, 52.52, 13.405, june22Morning) === 7,
    'before 07:30 update, tomorrow slot must align to today');
assert(pickUvPeak(uvi, {hourly: {uv_index: [1, 7.2]}}, 48.85, 2.35, berlinUviDay) === 7,
    'Open-Meteo fallback abroad');
const morningMeta = buildMetaLine(
    {sunrise: '2026-06-21T04:45:00+02:00', sunset: '2026-06-21T21:30:00+02:00'},
    {current: {uv_index: 1}, hourly: {uv_index: [1, 7]}},
    Date.parse('2026-06-21T07:00:00+02:00'),
    false
);
assert(morningMeta?.uv?.text === 'UV Max 7', `expected UV Max 7 badge, got ${JSON.stringify(morningMeta)}`);
const nightNoSun = buildMetaLine(
    null,
    {current: {uv_index: 0}, hourly: {uv_index: [0, 7]}},
    new Date(2026, 5, 21, 22, 30).getTime(),
    false
);
assert(nightNoSun === null, `nighttime fallback without sun data must stay hidden, got ${JSON.stringify(nightNoSun)}`);

// Personal pollen badge
const pollen = fixture('pollen.json');
const badge = pickPollenBadge(pollen, 52.52, 13.405, ['Birke'], true);
assert(badge === null, 'low-to-moderate birch must stay hidden when threshold is moderate+');
const modPollen = {
    content: [{
        region_id: 50,
        partregion_id: -1,
        Pollen: {Birke: {today: '2-3'}, Graeser: {today: '3'}},
    }],
};
const birkeBadge = pickPollenBadge(modPollen, 52.52, 13.405, ['Birke'], true);
assert(birkeBadge?.text === 'Birke · Mittel–Hoch' && birkeBadge.level === 'high',
    `unexpected pollen badge ${JSON.stringify(birkeBadge)}`);

// Storm nowcast
const stormNow = Date.parse('2026-11-29T14:00:00Z');
const poly = [[[13.3, 52.4], [13.5, 52.4], [13.5, 52.6], [13.3, 52.6], [13.3, 52.4]]];
const stormSoonFc = {
    features: [{
        geometry: {type: 'Polygon', coordinates: poly},
        properties: {OBJECT_TYPE_ID: 2, VALID_DATE: '2026-11-29T14:05:00Z'},
    }],
};
const soonStorm = decodeStormNowcast(stormSoonFc, 52.52, 13.405, stormNow);
assert(soonStorm?.state === 'starting' && soonStorm.startsInMin === 5,
    `current+1 bucket must report starting in 5 min, got ${JSON.stringify(soonStorm)}`);
assert(formatStormNowcast(soonStorm, false).includes('few min'), 'soon storm text');
const stormFc = {
    features: [
        {
            geometry: {type: 'Polygon', coordinates: poly},
            properties: {OBJECT_TYPE_ID: 2, VALID_DATE: '2026-11-29T14:20:00Z'},
        },
        {
            geometry: {type: 'Polygon', coordinates: poly},
            properties: {OBJECT_TYPE_ID: 2, VALID_DATE: '2026-11-29T14:25:00Z'},
        },
    ],
};
const stormNc = decodeStormNowcast(stormFc, 52.52, 13.405, stormNow);
assert(stormNc?.state === 'starting' && stormNc.startsInMin === 20, `unexpected storm ${JSON.stringify(stormNc)}`);
assert(formatStormNowcast(stormNc, false).includes('20 min'), 'formatted storm nowcast');
assert(decodeStormNowcast(stormFc, 48.1, 11.5, stormNow) === null, 'storm outside polygon');

// Radar episodes: the fixture is dry, so build tiny compressed 3x3 grids.
const dryFrame = 'eNpjYEAHAAASAAE=';
const wetFrame = 'eNpjYIAATgYYAAAAbAAK';
const rainFrame = 'eNpjZWBFgwAB1AAu';
function fakeRadar(values) {
    return {
        radar: values.map(([timestamp, precipitation_5]) => ({timestamp, precipitation_5})),
        bbox: [0, 0, 2, 2],
        latlon_position: {x: 1, y: 1},
    };
}
const tooManyFrames = fakeRadar(Array.from({length: 65}, () => ['2026-11-23T12:00:00Z', dryFrame]));
assert(decodeRadarNowcast(tooManyFrames, now) === null, 'more than 64 frames must be rejected');
const starting = decodeRadarNowcast(fakeRadar([
    ['2026-11-23T12:00:00Z', dryFrame],
    ['2026-11-23T12:05:00Z', wetFrame],
    ['2026-11-23T12:10:00Z', dryFrame],
]), Date.parse('2026-11-23T12:00:00Z'));
assert(starting?.state === 'starting' && starting.startsInMin === 5,
    `expected rain starting in 5 min, got ${JSON.stringify(starting)}`);
assert(starting.endsAtMs === Date.parse('2026-11-23T12:10:00Z'), 'rain end time');
const raining = decodeRadarNowcast(fakeRadar([
    ['2026-11-23T12:00:00Z', rainFrame],
    ['2026-11-23T12:05:00Z', dryFrame],
]), Date.parse('2026-11-23T12:00:00Z'));
assert(raining?.state === 'raining' && raining.endsAtMs === Date.parse('2026-11-23T12:05:00Z'),
    `expected running rain, got ${JSON.stringify(raining)}`);
assert(formatNowcast(raining, false).text.includes('Raining'), 'raining text');

assert(formatWindSummary(20, 90, 45, 'kmh', false) === 'Gusts 45 km/h',
    'a much stronger gust replaces the average wind');
assert(formatWindSummary(20, 90, 25, 'kmh', false) === 'E 20 km/h',
    'ordinary wind shows direction and speed');

const alertNow = new Date(2026, 10, 23, 12, 0).getTime();
assert(formatAlertExpiry(new Date(2026, 10, 23, 18, 0).toISOString(), alertNow, false, false) === 'until 18:00',
    'same-day alert expiry');
assert(formatAlertExpiry(new Date(2026, 10, 24, 18, 0).toISOString(), alertNow, false, false) === 'until Tue 18:00',
    'next-day alert expiry');

const stormBucket = Math.floor(Date.parse('2026-11-29T14:00:00Z') / 300000);
const activeFc = {
    features: [
        {
            geometry: {type: 'Polygon', coordinates: [[[13.3, 52.4], [13.5, 52.4], [13.5, 52.6], [13.3, 52.6], [13.3, 52.4]]]},
            properties: {OBJECT_TYPE_ID: 2, VALID_DATE: new Date(stormBucket * 300000).toISOString()},
        },
        {
            geometry: {type: 'Polygon', coordinates: [[[13.3, 52.4], [13.5, 52.4], [13.5, 52.6], [13.3, 52.6], [13.3, 52.4]]]},
            properties: {OBJECT_TYPE_ID: 2, VALID_DATE: new Date((stormBucket + 1) * 300000).toISOString()},
        },
    ],
};
const activeStorm = decodeStormNowcast(activeFc, 52.52, 13.405, stormBucket * 300000);
assert(activeStorm?.state === 'active' && activeStorm.endsAtMs === (stormBucket + 2) * 300000,
    `unexpected active storm ${JSON.stringify(activeStorm)}`);

const holeFc = {
    features: [{
        geometry: {type: 'MultiPolygon', coordinates: [[
            [[13.0, 52.0], [14.0, 52.0], [14.0, 53.0], [13.0, 53.0], [13.0, 52.0]],
            [[13.3, 52.3], [13.7, 52.3], [13.7, 52.7], [13.3, 52.7], [13.3, 52.3]],
        ]]},
        properties: {OBJECT_TYPE_ID: 2, VALID_DATE: new Date(stormBucket * 300000).toISOString()},
    }],
};
assert(decodeStormNowcast(holeFc, 52.5, 13.5, stormBucket * 300000) === null,
    'a point in a polygon hole is not in the storm');
assert(decodeStormNowcast(holeFc, 52.1, 13.1, stormBucket * 300000)?.state === 'active',
    'a point in the outer ring is in the storm');

// Duplicated Rust tables must stay in sync with the shared fixtures
// (src/uv.rs STATIONS, src/pollen.rs REGIONS, src/units.rs beaufort limits).
assert(UV_STATIONS.length === 38, `UV station count drifted: ${UV_STATIONS.length}`);
const fixtureCities = uvi.content.map(c => c.city).sort().join(',');
assert(UV_STATIONS.map(([name]) => name).sort().join(',') === fixtureCities,
    'UV station names must match the uvi fixture');
const pollenPairs = new Set(POLLEN_REGIONS.map(([r, p]) => `${r}:${p}`));
for (const c of pollen.content)
    assert(pollenPairs.has(`${c.region_id}:${c.partregion_id}`),
        `pollen region ${c.region_id}:${c.partregion_id} missing from JS table`);
assert(beaufort(0) === 0 && beaufort(1) === 1 && beaufort(12) === 3 && beaufort(118) === 12,
    'Beaufort limits must match src/units.rs');
assert(beaufort(3.6 * 0.2) === 0 && beaufort(3.6 * 32.6) === 11, 'Beaufort edges must match src/units.rs');

assert(arsFromWarnCell(711000101) === '110000000000', 'Berlin ARS');
assert(arsFromWarnCell(709162001) === '091620000000', 'München ARS');
assert(arsFromWarnCell(705711101) === '057110000000', 'Bielefeld ARS');
assert(arsFromWarnCell(704011001) === '040110000000', 'Bremen ARS');
assert(arsFromWarnCell(803159016) === '031590000000', 'Göttingen ARS');
assert(arsFromWarnCell(501000001) === null, 'special cells have no ARS');
const civil = civilAlertsFromDashboard([
    {id: 'mow.test-1', payload: {data: {provider: 'MOWAS', severity: 'Severe', headline: 'Test'}}},
    {id: 'dwd.1', payload: {data: {provider: 'DWD', headline: 'DWD'}}},
    {id: 'mow.cancel', payload: {data: {provider: 'MOWAS', msgType: 'Cancel', headline: 'Entwarnung'}}},
    {id: '../x', payload: {data: {provider: 'MOWAS', headline: 'unsafe'}}},
]);
assert(civil.length === 1 && civil[0].source === 'MOWAS', 'DWD, cancel and unsafe ids are filtered');
const topCivil = pickTopAlert({alerts: [
    {severity: 'extreme', event_en: 'DWD extreme'},
    {...civil[0], event_en: 'Civil'},
]}, Date.now(), false);
assert(topCivil.civil && topCivil.title === 'Civil', 'civil warnings outrank DWD in the shell');

print('weatherLogic: all checks passed');
