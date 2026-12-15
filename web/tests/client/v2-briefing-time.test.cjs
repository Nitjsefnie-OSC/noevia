'use strict';
// Briefing schedule times are shown and edited in the schedule's own IANA zone (#3902). DST boundaries use the scheduler's rule:
// a fall-back repeat fires at the first occurrence, a spring-forward gap fires at the first minute after the gap.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const ROOT = path.join(__dirname, '..', '..');
const m = {};
let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
  Object.assign(m, await server.ssrLoadModule('/src/v2/lib/briefing-time.ts'));
});
test.after(async () => { await server.close(); });

const NY = 'America/New_York';
const at = (iso) => Date.parse(iso);

test('winter and summer 08:00 in New York are 13:00Z and 12:00Z with the right zone name', () => {
  const w = m.nextBriefing(at('2027-01-15T00:00:00Z'), NY, 8, 0);
  assert.equal(new Date(w.instant).toISOString(), '2027-01-15T13:00:00.000Z');
  assert.match(w.label, /8:00\s?AM EST/);
  assert.equal(w.shifted, false);
  const s = m.nextBriefing(at('2027-07-15T00:00:00Z'), NY, 8, 0);
  assert.equal(new Date(s.instant).toISOString(), '2027-07-15T12:00:00.000Z');
  assert.match(s.label, /8:00\s?AM EDT/);
});

test('spring forward: 02:30 on 2027-03-14 does not exist, so it runs at 03:00 EDT and says so', () => {
  const r = m.nextBriefing(at('2027-03-14T00:00:00Z'), NY, 2, 30);
  assert.equal(new Date(r.instant).toISOString(), '2027-03-14T07:00:00.000Z');
  assert.match(r.label, /3:00\s?AM EDT/);
  assert.equal(r.shifted, true);
});

test('fall back: 01:30 on 2027-11-07 happens twice and the first one (EDT) is used', () => {
  const r = m.nextBriefing(at('2027-11-07T00:00:00Z'), NY, 1, 30);
  assert.equal(new Date(r.instant).toISOString(), '2027-11-07T05:30:00.000Z');
  assert.match(r.label, /1:30\s?AM EDT/);
  assert.equal(r.shifted, false);
});

test('the day after the transition keeps the wall-clock time, not the old UTC time', () => {
  const before = m.nextBriefing(at('2027-03-13T14:00:00Z'), NY, 8, 0); // Sat 09:00 EST already past 08:00 -> Sunday 08:00 EDT
  assert.equal(new Date(before.instant).toISOString(), '2027-03-14T12:00:00.000Z');
  const after = m.nextBriefing(at('2027-03-14T14:00:00Z'), NY, 8, 0);
  assert.equal(new Date(after.instant).toISOString(), '2027-03-15T12:00:00.000Z');
});

test('a time already past today rolls to tomorrow; a days list skips unselected weekdays', () => {
  const now = at('2027-01-15T14:00:00Z'); // Friday 09:00 EST
  assert.equal(new Date(m.nextBriefing(now, NY, 8, 0).instant).toISOString(), '2027-01-16T13:00:00.000Z');
  const monOnly = m.nextBriefing(now, NY, 8, 0, [1]);
  assert.equal(new Date(monOnly.instant).toISOString(), '2027-01-18T13:00:00.000Z');
});

test('UTC and a far zone show their own zone, and an invalid zone is refused', () => {
  const u = m.nextBriefing(at('2027-01-15T00:00:00Z'), 'UTC', 8, 0);
  assert.equal(new Date(u.instant).toISOString(), '2027-01-15T08:00:00.000Z');
  assert.match(u.label, /UTC/);
  const k = m.nextBriefing(at('2027-01-15T00:00:00Z'), 'Pacific/Kiritimati', 8, 0);
  assert.equal(new Date(k.instant).toISOString(), '2027-01-14T18:00:00.000Z');
  assert.equal(m.isValidZone('Mars/Olympus'), false);
  assert.equal(m.isValidZone(''), false);
  assert.equal(m.isValidZone(NY), true);
  assert.equal(m.nextBriefing(0, 'Mars/Olympus', 8, 0), null);
});
