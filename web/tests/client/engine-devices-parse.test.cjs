'use strict';
// The Engine page's device readings, pure part (src/v2/data/engine-devices-parse.ts): what GET /api/engine/devices says turned into what the screen draws.
// Honesty: null stays null ("Not measured", never 0), a gauge the server did not name is absent (a member's reduced answer draws none), unknown fields are
// ignored, and memory shared with the RAM is flagged and never added on top of it. Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');

function load(rel) {
  const src = fs.readFileSync(path.join(__dirname, '../..', rel), 'utf8');
  const out = ts.transpileModule(src, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exported = {};
  vm.runInNewContext(out, { exports: exported, Number, Array, Math, Set, Map, String, Object });
  return exported;
}
const P = load('src/v2/data/engine-devices-parse.ts');
/** Values built inside the loader's vm context have another Array prototype: compare through JSON. */
const plain = (v) => JSON.parse(JSON.stringify(v));

// The Backend plan's #8 answer (row 8 of agents/plans/2026-12-01-engine-view-backend.md), with synthetic device names.
const FULL = () => ({
  measuredAt: '2026-12-01T12:00:00Z',
  machines: [
    { machineId: 'server', name: 'This server', kind: 'server', source: 'local', reason: null, devices: [
      { id: 'igpu0', kind: 'igpu', name: 'Synthetic iGPU', memTotalBytes: 17719517184, memUsedBytes: 165548032, shared: { usedBytes: 14413824, totalBytes: 15572033536 }, sharesMemoryWith: 'ram', utilPct: 0, tempC: 46.0, powerW: 37.0, powerScope: 'package', clockMhz: 600, link: null },
      { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', memTotalBytes: null, memUsedBytes: null, shared: null, sharesMemoryWith: null, utilPct: null, tempC: 44.0, powerW: null, powerScope: null, clockMhz: null, link: null },
      { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 31143071744, memUsedBytes: 15860000000 },
      { id: 'cpu', kind: 'cpu', name: 'CPU', utilPct: 12.5 },
    ] },
    { machineId: 'm-engine', name: 'Synthetic engine', kind: 'engine', source: 'none', reason: 'noExporter', devices: [] },
  ],
});

test('the full answer: devices, flagged shared memory, and every gauge the server named', () => {
  const r = P.parseDevices(FULL());
  assert.equal(r.measuredAt, '2026-12-01T12:00:00Z');
  assert.equal(r.machines.length, 2);
  const server = r.machines[0];
  assert.deepEqual(plain({ id: server.id, kind: server.kind, source: server.source, reason: server.reason }), { id: 'server', kind: 'server', source: 'local', reason: null });
  const igpu = server.devices[0];
  assert.equal(igpu.kind, 'igpu');
  assert.equal(igpu.name, 'Synthetic iGPU');
  assert.equal(igpu.usesRam, true, 'sharesMemoryWith "ram" is flagged');
  assert.equal(igpu.memTotalBytes, 17719517184);
  assert.equal(igpu.memUsedBytes, 165548032);
  assert.equal(igpu.powerScope, 'package');
  assert.deepEqual(plain(igpu.readouts), { util: 0, temp: 46, power: 37, clock: 600 }, 'a measured 0 stays 0');
  const ram = server.devices[2];
  assert.equal(ram.usesRam, false);
  assert.deepEqual(plain(ram.readouts), {}, 'RAM names no gauges');
  assert.deepEqual(plain(server.devices[3].readouts), { util: 12.5 });
  assert.equal(P.serverMachine(r).id, 'server');
});

test('null means not measured: it stays null and never becomes 0', () => {
  const gpu = P.parseDevices(FULL()).machines[0].devices[1];
  assert.equal(gpu.memTotalBytes, null);
  assert.equal(gpu.memUsedBytes, null);
  assert.deepEqual(plain(gpu.readouts), { util: null, temp: 44, power: null, clock: null }, 'the gauges it named are there; the unmeasured ones are null');
  assert.equal('util' in gpu.readouts, true);
  assert.equal(gpu.usesRam, false);
});

test('a member answer (reduced device fields) names no gauges', () => {
  const reduced = FULL();
  reduced.machines[0].devices = reduced.machines[0].devices.map((d) => ({ id: d.id, kind: d.kind, name: d.name, memTotalBytes: d.memTotalBytes ?? null, memUsedBytes: d.memUsedBytes ?? null, sharesMemoryWith: d.sharesMemoryWith ?? null }));
  const r = P.parseDevices(reduced);
  for (const d of r.machines[0].devices) assert.deepEqual(plain(d.readouts), {}, `${d.id}: no gauges drawn`);
  assert.equal(r.machines[0].devices[0].usesRam, true, 'the shared-memory note still reaches a member');
  assert.equal(r.machines[0].devices[0].memUsedBytes, 165548032);
});

test('partial and odd answers are tolerated: missing fields, unknown fields, unknown kinds, junk entries', () => {
  const r = P.parseDevices({
    machines: [
      null, 7, { name: 'no id' },
      { machineId: 'a', extra: { deep: true }, devices: [
        { id: 'x', kind: 'quantum', name: '  ', memTotalBytes: -5, memUsedBytes: 'big', utilPct: 'high', futureField: [1, 2] },
        'junk', null, { kind: 'gpu', tempC: 55 },
      ] },
    ],
    somethingNew: 1,
  });
  assert.equal(r.measuredAt, null);
  assert.deepEqual(plain(r.machines.map((m) => m.id)), ['a'], 'a machine with no id is dropped');
  const a = r.machines[0];
  assert.equal(a.kind, 'other');
  assert.equal(a.source, 'unknown');
  assert.equal(a.devices.length, 2, 'junk entries are dropped');
  const [x, y] = a.devices;
  assert.equal(x.kind, 'other', 'an unknown kind is "other"');
  assert.equal(x.name, null, 'a blank name is no name');
  assert.equal(x.memTotalBytes, null, 'a negative size is not a size');
  assert.equal(x.memUsedBytes, null);
  assert.deepEqual(plain(x.readouts), { util: null }, 'a gauge the server named but did not give as a number is not measured');
  assert.equal(y.id, 'device-3', 'a device with no id gets a stable stand-in');
  assert.deepEqual(plain(y.readouts), { temp: 55 });
});

test('a key that is present but not a number is not measured (null), not absent', () => {
  const d = P.parseDevices({ machines: [{ machineId: 'a', devices: [{ id: 'x', kind: 'gpu', utilPct: 'high', tempC: null }] }] }).machines[0].devices[0];
  assert.deepEqual(plain(d.readouts), { util: null, temp: null });
});

test('activity: idle and busy are kept, any other state is unknown, speed only as a number, a row without a model is dropped; no list is null, not empty', () => {
  const r = P.parseDevices({ machines: [], activity: [
    { model: 'a', machineId: 'local', state: 'busy', tokensPerSecond: 12.5 },
    { model: 'b', state: 'idle', tokensPerSecond: 'fast' },
    { model: 'l', machineId: 'local', state: 'loading', tokensPerSecond: null },
    { model: 'c', state: 'unknown' }, { model: 'd', state: 'dreaming' }, { state: 'idle' }, null,
  ] });
  assert.deepEqual(plain(r.activity), [
    { model: 'a', machineId: 'local', state: 'busy', tokensPerSecond: 12.5 },
    { model: 'b', machineId: null, state: 'idle', tokensPerSecond: null },
    { model: 'l', machineId: 'local', state: 'loading', tokensPerSecond: null },
    { model: 'c', machineId: null, state: 'unknown', tokensPerSecond: null },
    { model: 'd', machineId: null, state: 'unknown', tokensPerSecond: null },
  ]);
  assert.equal(P.parseDevices({ machines: [], activity: 'busy' }).activity, null);
});

test('held by device: only this machine, with bytes and the state the activity list gives', () => {
  const part = (deviceId, weightsBytes, kvBytes = null) => ({ deviceId, weightsBytes, kvBytes, computeBytes: null });
  const placed = [{ model: 'a', machineId: 'local', parts: [part('gpu0', 7, 3), part('ram', null)] }, { model: 'b', machineId: 'other', parts: [part('gpu0', 5)] }];
  const held = P.heldByDevice(placed, [{ model: 'a', machineId: 'local', state: 'busy', tokensPerSecond: null }], ['local']);
  assert.deepEqual(plain(held.get('gpu0')), [{ model: 'a', bytes: 10, state: 'busy' }]);
  assert.deepEqual(plain(held.get('ram')), [{ model: 'a', bytes: null, state: 'busy' }]);
  assert.equal(P.heldByDevice(placed, null, ['local']).get('gpu0')[0].state, null);
});

test('held by device: a row without a machine id belongs only to the card that asks for null (the engine), in placement and in activity', () => {
  const parts = [{ deviceId: 'gpu0', weightsBytes: 1, kvBytes: null, computeBytes: null }];
  const placed = [{ model: 'a', machineId: null, parts }, { model: 'b', machineId: 'm2', parts }];
  const activity = [{ model: 'a', machineId: null, state: 'busy', tokensPerSecond: 1 }, { model: 'b', machineId: null, state: 'busy', tokensPerSecond: 1 }];
  assert.deepEqual(plain(P.heldByDevice(placed, activity, ['local', null]).get('gpu0')), [{ model: 'a', bytes: 1, state: 'busy' }]);
  assert.deepEqual(plain(P.heldByDevice(placed, activity, ['m2']).get('gpu0')), [{ model: 'b', bytes: 1, state: null }], 'the other machine gets neither the unnamed model nor the unnamed activity');
});

test('not the devices shape at all: no reading', () => {
  for (const bad of [null, undefined, 'x', 3, [], {}, { machines: 'none' }, { machines: {} }]) assert.equal(P.parseDevices(bad), null, JSON.stringify(bad));
  assert.deepEqual(plain(P.parseDevices({ machines: [] })), { measuredAt: null, machines: [], activity: null });
});

test('machine state: readings, "no reader yet" (source none), or an empty list', () => {
  const r = P.parseDevices(FULL());
  assert.equal(P.machineState(r.machines[0]), 'devices');
  assert.equal(P.machineState(r.machines[1]), 'noReadings');
  const none = P.parseDevices({ machines: [{ machineId: 'a', source: 'none', devices: [] }, { machineId: 'b', reason: 'noExporter', devices: [] }, { machineId: 'c', source: 'local', devices: [] }, { machineId: 'd', source: 'none', devices: [{ id: 'g', kind: 'gpu' }] }] }).machines;
  assert.deepEqual(plain(none.map(P.machineState)), ['noReadings', 'noReadings', 'empty', 'devices'], 'readings that are there are drawn whatever the source says');
});

test('how full: a percentage only when both numbers were measured, clamped to the bar', () => {
  assert.equal(P.fillPercent(50, 200), 25);
  assert.equal(P.fillPercent(0, 200), 0);
  assert.equal(P.fillPercent(300, 200), 100, 'over the total fills the bar, it does not overflow it');
  assert.equal(P.fillPercent(null, 200), null);
  assert.equal(P.fillPercent(50, null), null);
  assert.equal(P.fillPercent(50, 0), null, 'no total: no bar');
});

test('which devices get a memory line: graphics and RAM always, others only with numbers', () => {
  const [igpu, gpu, ram, cpu] = P.parseDevices(FULL()).machines[0].devices;
  assert.deepEqual(plain([igpu, gpu, ram, cpu].map(P.hasMemoryLine)), [true, true, true, false]);
  const extra = P.parseDevices({ machines: [{ machineId: 'a', devices: [{ id: 'c', kind: 'cpu', memTotalBytes: 10 }] }] }).machines[0].devices[0];
  assert.equal(P.hasMemoryLine(extra), true);
});

test('machines are found by id; the first of two with the same id wins', () => {
  const r = P.parseDevices({ machines: [{ machineId: 'a', name: 'first' }, { machineId: 'a', name: 'second' }, { machineId: 'b' }] });
  const byId = P.machinesById(r);
  assert.equal(byId.get('a').name, 'first');
  assert.equal(byId.size, 2);
  assert.equal(P.machinesById(null).size, 0);
  assert.equal(P.serverMachine(r), null, 'no machine says it is the server');
});

test('the parser looks at no name: a device called like a product is just a device', () => {
  const src = fs.readFileSync(path.join(__dirname, '../../src/v2/data/engine-devices-parse.ts'), 'utf8');
  const code = src.replace(/\/\/.*$/gm, '');
  assert.doesNotMatch(code, /\.name\s*(===|!==|\.(includes|startsWith|match|test))/);
  assert.doesNotMatch(code, /nvidia|\bamd\b|intel|radeon|geforce/i);
});

// ---------- R1 of the review of #202: "Busy" is a percentage, so it is 0 to 100 and never negative or not-a-number ----------

test('Busy (utilPct) is clamped to 0-100: a figure over 100 reads 100, a negative or not-a-number one is not measured', () => {
  const read = (v) => {
    const r = P.parseDevices({ machines: [{ machineId: 'a', devices: [{ id: 'x', kind: 'gpu', utilPct: v }] }] });
    return r.machines[0].devices[0].readouts.util;
  };
  assert.equal(read(135), 100, 'over 100 is capped at 100, never shown as 135');
  assert.equal(read(100.0001), 100);
  assert.equal(read(100), 100);
  assert.equal(read(0), 0, 'a measured 0 stays 0');
  assert.equal(read(12.5), 12.5);
  assert.equal(read(-4), null, 'negative: not measured');
  assert.equal(read(Number.NaN), null, 'not-a-number: not measured');
  assert.equal(read(Infinity), null, 'infinite: not measured');
  assert.equal(read('88'), null, 'a string is not a number');
  assert.equal(read(null), null);
});

// ---------- R2: the 100 % cap is for the bar only; the words keep the real ratio, or say the figures disagree ----------

test('memory figure: the bar is capped at 100, and "used larger than total" is flagged as figures that disagree', () => {
  assert.deepEqual(plain(P.memoryFigure(8, 16)), { barPct: 50, ratioPct: 50, disagree: false });
  assert.deepEqual(plain(P.memoryFigure(16, 16)), { barPct: 100, ratioPct: 100, disagree: false }, 'exactly full is not a disagreement');
  assert.deepEqual(plain(P.memoryFigure(0, 16)), { barPct: 0, ratioPct: 0, disagree: false });
  assert.deepEqual(plain(P.memoryFigure(20, 16)), { barPct: 100, ratioPct: 125, disagree: true }, 'the bar stops at 100; the real ratio is kept and flagged');
  assert.equal(P.memoryFigure(null, 16), null);
  assert.equal(P.memoryFigure(8, null), null);
  assert.equal(P.memoryFigure(8, 0), null, 'a total of 0 gives no ratio');
});

// ---------- R3: the reading's age, and when it counts as stale ----------

test('reading age: seconds since measuredAt, stale past 30 s, nothing when it cannot be told', () => {
  const now = Date.parse('2026-12-01T12:00:45Z');
  assert.deepEqual(plain(P.readingAge('2026-12-01T12:00:33Z', now)), { seconds: 12, stale: false });
  assert.deepEqual(plain(P.readingAge('2026-12-01T12:00:15Z', now)), { seconds: 30, stale: false }, 'exactly 30 s is still live');
  assert.deepEqual(plain(P.readingAge('2026-12-01T12:00:14Z', now)), { seconds: 31, stale: true });
  assert.deepEqual(plain(P.readingAge('2026-12-01T12:00:50Z', now)), { seconds: 0, stale: false }, 'a time ahead of this clock reads as just now');
  assert.equal(P.STALE_AFTER_SECONDS, 30);
  for (const bad of [null, '', 'soon', '2026-99-99T00:00:00Z']) assert.equal(P.readingAge(bad, now), null, String(bad));
});

test('age unit: seconds under a minute, minutes under an hour, then hours (always whole numbers, rounded down)', () => {
  assert.deepEqual(plain(P.ageUnit(0)), { unit: 's', n: 0 });
  assert.deepEqual(plain(P.ageUnit(59)), { unit: 's', n: 59 });
  assert.deepEqual(plain(P.ageUnit(60)), { unit: 'min', n: 1 });
  assert.deepEqual(plain(P.ageUnit(3599)), { unit: 'min', n: 59 });
  assert.deepEqual(plain(P.ageUnit(3600)), { unit: 'h', n: 1 });
  assert.deepEqual(plain(P.ageUnit(7300)), { unit: 'h', n: 2 });
});
