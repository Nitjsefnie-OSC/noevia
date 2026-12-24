'use strict';
// Two shapes for the dust: tonight's moon (the Diary) and her dawn (Novie's page). Numbers in, grains out.
//
// FOR THE DUST BUILDER, what the engine needs for them (nothing outside shapes/ was touched):
//  1. The engine calls Chat's grains(), sky() and chatPlace(). Each shape has the same three: moonGrains/moonSky/moonPlace and dawnGrains/dawnSky/dawnPlace. Both skies
//     have the `page` and `r` that draw() uses. Counts differ (4012 and 4000, Chat 4030): size the arrays by the shape. Travelling from page to page, pair grain i with grain i.
//  2. Tint: her light asks for warm = 0.9. Today that is cut to 0.35 and looks almost white. A fourth tint of 0.9 gives the drawing's rose (hub reports/dust-moon-dawn/shots.mjs
//     has the three replaced lines; the "tint-" pictures show it). By day that tint at full weight, not half.
//  3. Moon: moonSky(page, moonAt(Date.now()), isSouthern(Intl.DateTimeFormat().resolvedOptions().timeZone), colors.day). Once when the page opens or comes back into sight; no
//     timer, no spring. The Diary tells the layer nothing, not a count either.
//  4. Dawn: dawnOf(state, dawnHour(Date.now())). `state` only from what the app knows: locked, no answer yet or connection lost is 'unknown'. Springs on `at` and `light`; when the
//     light comes from 0, set `at` at once, so it rises where she is and doesn't wander there.
//  5. While dawnOf().breathes, frames go on (at most 30 a second) with breath(seconds since it began); let it run out towards 0 at the end. Nothing breathes when still or hidden.
//     Awake, the light moves about 12 points an hour on a phone: a new look when something is told anyway is enough.
//  6. Her page leaves about 60 points free under the bar on a phone, 90 on a computer. The soft red haze behind the grains in the drawing is no grain: it needs a gradient under them.
//  7. dust-world's test lists the files of dust/ only. The rules for shapes/ are held here.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer } = require('./v2-dom-harness.cjs');

let server, moon, dawn, world;
test.before(async () => {
  server = await startServer();
  moon = await server.ssrLoadModule('/src/v2/dust/shapes/moon.ts');
  dawn = await server.ssrLoadModule('/src/v2/dust/shapes/dawn.ts');
  world = await server.ssrLoadModule('/src/v2/dust/dust-world.ts');
});
test.after(async () => { await server.close(); });
const near = (a, b, by, what) => assert.ok(Math.abs(a - b) <= by, `${what}: ${a}, not ${b}`);
const PAGE = { width: 393, height: 750, top: 62, foot: 750, floor: 750, words: [] };
const WIDE = { ...PAGE, width: 1160, height: 860, foot: 860, floor: 860 };

// U.S. Naval Observatory, aa.usno.navy.mil/api/moon/phases/year?year=2018 to 2027, read Dec 24, 2026. Universal time.
const USNO = {
  new: ['2018-07-13 02:48', '2019-03-06 16:04', '2020-05-22 17:39', '2021-10-06 11:05', '2022-04-30 20:28', '2023-08-16 09:38', '2024-02-09 22:59', '2025-06-25 10:31', '2026-11-09 07:02', '2027-04-06 23:51'],
  first: ['2018-12-15 11:49', '2019-05-12 01:12', '2020-12-21 23:41', '2021-03-21 14:40', '2022-10-03 00:14', '2023-01-28 15:19', '2024-06-14 05:18', '2025-11-28 06:59', '2026-04-24 02:32', '2027-09-07 18:31'],
  full: ['2018-11-23 05:39', '2019-01-21 05:16', '2020-09-02 05:22', '2021-11-19 08:57', '2022-04-16 18:55', '2023-10-28 20:24', '2024-02-24 12:30', '2025-07-10 20:37', '2026-12-24 01:28', '2027-05-20 10:59', '2026-12-24 01:28'],
  last: ['2018-02-07 15:54', '2019-04-26 22:18', '2020-09-10 09:26', '2021-04-04 10:02', '2022-07-20 14:19', '2023-12-05 05:49', '2024-05-30 17:13', '2025-10-13 18:13', '2026-03-11 09:38', '2027-08-25 02:27'],
};
const at = (s) => Date.parse(`${s.replace(' ', 'T')}:00Z`);

test('new, half and full when the Naval Observatory says so, within two hours, over ten years', () => {
  let n = 0;
  for (const [name, goal] of [['new', 0], ['first', 90], ['full', 180], ['last', 270]]) for (const s of USNO[name]) {
    const side = (h) => ((moon.moonAt(at(s) + h * 3600_000).ahead - goal + 540) % 360) - 180;
    assert.ok(side(-2) < 0 && side(2) > 0, `${name} ${s}: ${side(-2)} and ${side(2)}`);
    // The numbers are far better than asked for: minutes.
    near(side(0), 0, 0.1, `${name} ${s}`);
    n += 1;
  }
  assert.ok(n >= 24, `${n} dates`);
});

test('its lean and how much is lit: the worked examples in Meeus (48.a and 53.a, April 12, 1992)', () => {
  const m = moon.moonAt(Date.UTC(1992, 3, 12) - 59_000);
  near(m.lit, 0.6786, 0.001, 'lit');
  near(m.phase, 69.08, 0.1, 'phase');
  near(m.edge, 285, 0.2, 'bright edge');
  near(m.north, 15.08, 0.2, 'its north');
});

/** Middle of the lit grains, from the middle of the moon, in its radius. */
function lit(when, south, day = false, page = PAGE) {
  const g = moon.moonGrains(), s = moon.moonSky(page, moon.moonAt(at(when)), south, day), out = new Float32Array(3);
  let n = 0, x = 0, y = 0;
  for (let i = 0; i < g.n; i += 1) { moon.moonPlace(g, i, s, out); if (g.kind[i] === 0 && out[2] > 0.2) { n += 1; x += (out[0] - s.x) / s.r; y += (out[1] - s.y) / s.r; } }
  return { n, x: x / n, y: y / n };
}
test('what is drawn is that moon: growing it is lit on the right, in the south on the left, by night and by day', () => {
  for (const day of [false, true]) {
    const full = lit('2026-12-24 01:28', false, day), first = lit('2026-12-17 05:43', false, day), last = lit('2026-12-30 18:59', false, day), fresh = lit('2026-12-09 00:52', false, day);
    assert.ok(first.x > 0.25 && last.x < -0.25, `${first.x} ${last.x}`);
    assert.ok(Math.abs(full.x) < 0.15 && full.n > 800, `${full.x} ${full.n}`);
    assert.ok(first.n / full.n > 0.35 && first.n / full.n < 0.65, `half of it: ${first.n / full.n}`);
    assert.ok(fresh.n < full.n / 50, `new moon: ${fresh.n}`);
    const below = lit('2026-12-17 05:43', true, day);
    near(below.x, -first.x, 0.06, 'south, left and right'); near(below.y, -first.y, 0.06, 'south, up and down');
  }
});

test('the hemisphere comes from the time zone, northern when it says nothing', () => {
  for (const z of ['America/Sao_Paulo', 'America/Argentina/Ushuaia', 'Africa/Johannesburg', 'Australia/Sydney', 'Pacific/Auckland', 'Asia/Jakarta', 'Indian/Mauritius']) assert.equal(moon.isSouthern(z), true, z);
  for (const z of ['America/New_York', 'America/Bogota', 'Europe/Oslo', 'Asia/Singapore', 'Africa/Lagos', 'Pacific/Honolulu', 'UTC', 'Etc/GMT+5', '', undefined]) assert.equal(moon.isSouthern(z), false, String(z));
});

test('her day: from 5 in the morning to 4 at night in New York, summer and winter', () => {
  near(dawn.dawnHour(Date.UTC(2026, 11, 24, 10)), 5, 0.001, 'winter');
  near(dawn.dawnHour(Date.UTC(2026, 6, 1, 9, 30)), 5.5, 0.001, 'summer');
  near(dawn.dawnHour(Date.UTC(2026, 11, 24, 5)), 0, 0.001, 'midnight');
  let before = -1;
  for (let h = 0; h <= 23; h += 0.5) { const d = dawn.dawnOf('awake', (5 + h) % 24); assert.ok(d.at > before && d.at < 1, `${h}: ${d.at}`); assert.ok(d.light > 0.5 && !d.breathes); before = d.at; }
  assert.equal(dawn.dawnOf('awake', 4.5).at, before, 'up late: it waits at the end');
  assert.equal(dawn.dawnOf('answering', 14).at, dawn.dawnOf('awake', 14).at);
});

test('asleep there is a trace, and no light at all for anything the app does not know', () => {
  for (const h of [4.2, 14, NaN]) assert.deepEqual(dawn.dawnOf('asleep', h), dawn.dawnOf('asleep', 0));
  const trace = dawn.dawnOf('asleep', 4.2);
  assert.ok(trace.light > 0 && trace.light < 0.3 && !trace.breathes);
  const g = dawn.dawnGrains(), out = new Float32Array(3);
  for (const [state, h] of [['unknown', 14], ['locked', 14], [undefined, 14], ['', 5], ['awake', NaN], ['answering', undefined]]) {
    const d = dawn.dawnOf(state, h);
    assert.deepEqual([d.light, d.breathes], [0, false], String(state));
    for (const page of [PAGE, WIDE]) {
      const s = dawn.dawnSky(page, d.at, d.light, 1);
      let edge = 0;
      for (let i = 0; i < g.n; i += 1) { dawn.dawnPlace(g, i, s, out); if (g.warm[i] > 0) assert.equal(out[2], 0); else if (out[2] > 0) edge += 1; }
      assert.ok(edge > 500, 'the grey edge is there');
    }
  }
});

test('the light stands where she is, and only an answer makes it breathe: slowly, unevenly, never off', () => {
  const g = dawn.dawnGrains(), out = new Float32Array(3);
  const middle = (h) => { const d = dawn.dawnOf('awake', h), s = dawn.dawnSky(PAGE, d.at, d.light); let sum = 0, x = 0; for (let i = 0; i < g.n; i += 1) if (g.warm[i] > 0) { dawn.dawnPlace(g, i, s, out); sum += out[2]; x += out[0] * out[2]; } return x / sum; };
  assert.ok(middle(6) < middle(12) - 30 && middle(12) < middle(22) - 60, [6, 12, 22].map(middle).join());
  assert.equal(dawn.breath(0), 0);
  const v = Array.from({ length: 3000 }, (_, i) => dawn.breath(i / 100));
  assert.ok(Math.max(...v) <= 1 && Math.min(...v) >= -1);
  let steepest = 0;
  for (let i = 1; i < v.length; i += 1) steepest = Math.max(steepest, Math.abs(v[i] - v[i - 1]) * 100);
  assert.ok(steepest < 1.7, `slow: ${steepest}`);
  const tops = v.flatMap((x, i) => (i > 0 && i < v.length - 1 && x > v[i - 1] && x >= v[i + 1] ? [x] : []));
  assert.ok(Math.max(...tops) - Math.min(...tops) > 0.2, 'no two alike');
  assert.ok(dawn.dawnSky(PAGE, 0, 0.86, -1).light > 0.6);
});

test('the same grains every time, no more of them than in Chat, all numbers sound on every page', async () => {
  const again = await startServer();
  try {
    const most = world.grains(false).n, m2 = await again.ssrLoadModule('/src/v2/dust/shapes/moon.ts'), d2 = await again.ssrLoadModule('/src/v2/dust/shapes/dawn.ts');
    assert.deepEqual(m2.moonGrains(), moon.moonGrains());
    assert.deepEqual(d2.dawnGrains(), dawn.dawnGrains());
    assert.ok(moon.moonGrains().n <= most && dawn.dawnGrains().n <= most);
  } finally { await again.close(); }
  const out = new Float32Array(3), pages = [PAGE, WIDE, { ...PAGE, width: 320, height: 300, foot: 300, floor: 300 }, { ...PAGE, foot: 40 }, { ...PAGE, width: 2400 }];
  for (const page of pages) for (const day of [false, true]) {
    const g = moon.moonGrains(), s = moon.moonSky(page, moon.moonAt(at('2026-12-20 12:00')), false, day);
    for (let i = 0; i < g.n; i += 1) { moon.moonPlace(g, i, s, out); assert.ok(out.every(Number.isFinite) && out[2] >= 0 && out[2] <= 1); }
    const h = dawn.dawnGrains(), k = dawn.dawnSky(page, 0.7, 1, 1);
    for (let i = 0; i < h.n; i += 1) { dawn.dawnPlace(h, i, k, out); assert.ok(out.every(Number.isFinite) && out[2] >= 0 && out[2] <= 1, `${i}: ${out}`); }
  }
});

test('nothing in the two shapes asks anybody, rolls dice, waits, or looks at the page', () => {
  const dir = path.join(__dirname, '..', '..', 'src', 'v2', 'dust', 'shapes');
  for (const f of ['dots.ts', 'moon.ts', 'dawn.ts']) {
    const src = fs.readFileSync(path.join(dir, f), 'utf8').replace(/^\s*(\/\/|\/\*|\*).*$/gm, '');
    assert.doesNotMatch(src, /Math\.random|Date\.now|new Date|fetch|WebSocket|geolocation|navigator|document|window|setTimeout|setInterval|requestAnimationFrame|localStorage/, f);
    for (const [, from] of src.matchAll(/from '([^']+)'/g)) assert.match(from, /^(\.\.\/dust-world|\.\/dots)$/, f);
  }
});
