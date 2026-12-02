/* Run with: gjs -m tests/weather_logic_test.js
 * Covers the shell widget's copied weather logic; the Rust twin is tested in
 * src/radar.rs and src/ui/daily.rs.
 */

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {
    RAIN_THRESHOLD,
    buildHourlyView,
    buildMetaLine,
    decodeRadarNowcast,
    formatNowcast,
    inflateZlib,
    isGerman,
    pickTopAlert,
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

assert(RAIN_THRESHOLD === 2, 'threshold must match src/radar.rs');
assert(isGerman({language: 'de'}) && !isGerman({language: 'en'}), 'language switch');

print('weatherLogic: all checks passed');
