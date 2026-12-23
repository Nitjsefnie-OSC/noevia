'use strict';
// Engine > Live "Right now": what each model is doing, from the `activity` list on GET /api/engine/devices, and the motion that goes with it.
// Rendered in jsdom (v2-dom-harness.cjs; no layout and no real animation: motion is asserted by what is marked to move). Synthetic names only.
// Rule under test: nothing moves unless the server said a model is working AND the reading is current; missing data is said in words.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const LONG = 600_000;
const MODELS = () => [{ name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: false, source: 'cache' }];
const busy = (state, tokensPerSecond = null) => [{ model: 'synth-chat-big', machineId: 'local', state, tokensPerSecond }];
const reading = (activity, ageSec = 1) => ({
  measuredAt: new Date(Date.now() - ageSec * 1000).toISOString(),
  ...(activity === undefined ? {} : { activity }),
  machines: [{ machineId: 'local', name: 'Local engine', kind: 'engine', source: 'local', reason: null, devices: [
    { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', memTotalBytes: 16 * GIB, memUsedBytes: 8 * GIB, sharesMemoryWith: null, utilPct: 73 },
    { id: 'cpu', kind: 'cpu', name: 'CPU', utilPct: 12 },
  ] }],
});
const PLACEMENT = { version: 'pl-1', models: [{ model: 'synth-chat-big', machineId: 'local', parts: [{ deviceId: 'gpu0', weightsBytes: 5 * GIB, kvBytes: GIB, computeBytes: 0 }], source: 'measured' }] };

function handler(devices) {
  return (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/engine/devices') { const v = devices(); return v === null ? json({ error: 'not_found' }, 404) : v; }
    if (p === '/api/engine/placement') return PLACEMENT;
    if (p === '/api/features') return { flags: { engineView: true, enginePlacementApply: false } };
    if (p === '/api/stats') return { up: true, tokensPerSecond: 41.2, requestCount: 7 };
    if (p === '/api/models/machines') return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }], services: [], health: { services: {}, machines: { local: 'up' } } };
    if (p === '/api/models/assignments') return { admin: true, services: [] };
    return undefined;
  };
}
async function mount(d, intervals = {}) {
  const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
  clearRequestCache();
  const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
  await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: MODELS(), intervals: { stats: LONG, machines: LONG, slow: LONG, devices: LONG, placement: LONG, age: LONG, ...intervals } }));
  await d.settle(250);
}
const run = (devices, body, intervals) => withDom(server, { role: 'admin', hash: '#/engine/live', handler: handler(devices) }, async (d) => { await mount(d, intervals); await body(d); });
const now = (d) => d.q('[data-engine-now]');
const note = (d, id) => d.q(`[data-now-note="${id}"]`);
const moving = (d) => d.qa('[data-engine-flow="moving"]').length;

test('two machines share a device id and the server names no machine: the model and its work show on the engine card only', async () => {
  const gpu = { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', memTotalBytes: 16 * GIB, memUsedBytes: 8 * GIB, sharesMemoryWith: null, utilPct: 50 };
  const two = () => ({ measuredAt: new Date().toISOString(), activity: [{ model: 'synth-chat-big', state: 'busy', tokensPerSecond: null }], machines: [
    { machineId: 'local', name: 'Local engine', kind: 'engine', source: 'local', reason: null, devices: [gpu] },
    { machineId: 'm2', name: 'Garage box', kind: 'engine', source: 'agent', reason: null, devices: [gpu] },
  ] });
  const base = handler(two);
  const h = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/engine/placement') return { version: 'pl-2', models: [{ ...PLACEMENT.models[0], machineId: null }] };
    if (p === '/api/models/machines') return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }, { id: 'm2', name: 'Garage box', address: '10.0.0.2', services: [] }], services: [], health: { services: {}, machines: { local: 'up', m2: 'up' } } };
    return base(rel);
  };
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: h }, async (d) => {
    await mount(d);
    const engine = d.q('[data-machine="local"] [data-device="gpu0"]');
    const other = d.q('[data-machine="m2"] [data-device="gpu0"]');
    assert.ok(engine && other, 'both cards show their gpu0');
    assert.ok(engine.querySelector('[data-held="synth-chat-big"]'));
    assert.equal(engine.getAttribute('data-working'), 'true');
    assert.ok(!other.querySelector('[data-held]'), 'nothing is placed on the other machine');
    assert.ok(!other.getAttribute('data-working'));
    assert.ok(!other.querySelector('[data-engine-flow]'));
  });
});

test('busy: the model says so, its speed shows only once a reply finishes, its device lists it and is marked working, and the flow runs in both places', async () => {
  await run(() => reading(busy('busy')), async (d) => {
    const row = now(d).querySelector('[data-activity="busy"]');
    assert.match(row.textContent, /synth-chat-big/);
    assert.match(row.textContent, /Busy · speed shows when a reply finishes/);
    assert.doesNotMatch(row.textContent, /tok\/s/);
    const gpu = d.q('[data-device="gpu0"]');
    assert.equal(gpu.getAttribute('data-working'), 'true');
    assert.match(gpu.querySelector('[data-held="synth-chat-big"]').textContent, /synth-chat-big6\sGiB/);
    assert.equal(gpu.querySelector('[data-busy-bar] [role="meter"]').getAttribute('aria-valuenow'), '73');
    assert.ok(!d.q('[data-device="cpu"]').getAttribute('data-working'), 'a device holding nothing is not marked working');
    assert.equal(moving(d), 2);
    assert.ok(!note(d, 'old'));
  });
});

test('loading: says Loading without motion or unknown markers (#3619)', async () => {
  await run(() => reading(busy('loading')), async (d) => {
    const row = now(d).querySelector('[data-activity="loading"]');
    assert.ok(row);
    assert.match(row.textContent, /synth-chat-big/);
    assert.match(row.textContent, /Loading/);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
    assert.ok(!d.q('[data-working]'));
    assert.ok(!d.q('[data-unknown]'));
  });
});

test('idle stays still; a speed that arrives with it is said as the last reply', async () => {
  await run(() => reading(busy('idle', 42.25)), async (d) => {
    assert.match(now(d).textContent, /Idle · just finished at 42\.[23] tok\/s/);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
    assert.ok(!d.q('[data-working]'));
    assert.ok(!d.q('[data-unknown]'));
  });
});

test('unknown: a muted "?" with "Not measured", on the model and on its device, and nothing moves', async () => {
  await run(() => reading(busy('unknown')), async (d) => {
    const row = now(d).querySelector('[data-activity="unknown"]');
    assert.equal(row.querySelector('[data-unknown]').textContent, '?');
    assert.match(row.textContent, /\? Not measured/);
    assert.ok(d.q('[data-device="gpu0"] [data-held-unknown] [data-unknown]'));
    assert.match(d.q('[data-device="gpu0"] [data-held-unknown]').textContent, /^\? Activity not measured$/);
    assert.ok(!d.q('[data-held-unknown] .sr-only'), 'the words are on screen, not only for a screen reader');
    assert.equal(d.qa('[data-engine-flow]').length, 0);
  });
});

test('the server\'s own shape: machine "engine" fills the engine card, and a graphics card with an unreadable driver is said', async () => {
  const gpuless = () => ({ measuredAt: new Date().toISOString(), activity: [{ model: 'synth-chat-big', machineId: 'engine', state: 'busy', tokensPerSecond: null }], machines: [
    { machineId: 'engine', name: 'engine', kind: 'engine', source: 'agent', reason: 'unsupportedDriver', windowMs: 2000, devices: [{ id: 'cpu', kind: 'cpu', name: null, utilPct: 12, memUsedBytes: null, memTotalBytes: null }, { id: 'ram', kind: 'ram', name: null, utilPct: null, tempC: null, powerW: null, clockMhz: null, memUsedBytes: GIB, memTotalBytes: 4 * GIB }] },
  ] });
  await run(gpuless, async (d) => {
    const card = d.q('[data-machine="local"]');
    assert.ok(card.querySelector('[data-device="cpu"]'), 'the engine card has the readings');
    assert.match(card.querySelector('[data-unsupported-driver]').textContent, /driver that cannot be read yet/);
    assert.ok(!card.querySelector('[data-device="ram"] [data-readout]'), 'RAM lists no empty gauges');
  });
  const empty = () => ({ ...gpuless(), machines: [{ ...gpuless().machines[0], devices: [] }] });
  await run(empty, async (d) => {
    assert.ok(d.q('[data-machine="local"] [data-unsupported-driver]'));
    assert.doesNotMatch(d.q('[data-machine="local"]').textContent, /lists no devices/);
  });
});

test('no placement route: it says which device holds a model is not measured', async () => {
  const base = handler(() => reading(busy('idle')));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: (rel) => (rel.split('?')[0] === '/api/engine/placement' ? json({ error: 'not_found' }, 404) : base(rel)) }, async (d) => {
    await mount(d);
    assert.match(note(d, 'no-placement').textContent, /holds each model is not measured/);
    assert.ok(!d.q('[data-held]'));
  });
});

test('member: the server names the engine after a merged machine the page has no list of; the card still takes its readings', async () => {
  const merged = () => ({ measuredAt: new Date().toISOString(), activity: [], machines: [
    { machineId: 'workstation-7', name: 'workstation-7', kind: 'engine', source: 'agent', reason: 'unsupportedDriver', devices: [{ id: 'cpu', kind: 'cpu', name: null, memUsedBytes: null, memTotalBytes: GIB }] },
  ] });
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: handler(merged) }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: false, models: MODELS(), intervals: { stats: LONG, machines: LONG, slow: LONG, devices: LONG, placement: LONG, age: LONG } }));
    await d.settle(250);
    const card = d.q('[data-machine="local"]');
    assert.ok(card.querySelector('[data-device="cpu"]'));
    assert.ok(card.querySelector('[data-unsupported-driver]'));
  });
});

test('administrator: an engine id that the machines list does not confirm is not put on another machine\'s card', async () => {
  const other = () => ({ measuredAt: new Date().toISOString(), activity: [], machines: [
    { machineId: 'box-b', name: 'box-b', kind: 'engine', source: 'agent', reason: null, devices: [{ id: 'cpu', kind: 'cpu', name: null, utilPct: 50 }] },
  ] });
  await run(other, async (d) => {
    assert.ok(d.q('[data-machine="local"]'));
    assert.ok(!d.q('[data-machine="local"] [data-device]'));
  });
});

test('two engine cards: a reading sent as "local" goes to the card "local" was merged into, and to no other', async () => {
  const one = () => ({ measuredAt: new Date().toISOString(), activity: [], machines: [
    { machineId: 'local', name: 'Local engine', kind: 'engine', source: 'agent', reason: null, devices: [{ id: 'cpu', kind: 'cpu', name: null, utilPct: 50 }] },
  ] });
  const base = handler(one);
  const h = (rel) => (rel.split('?')[0] === '/api/models/machines'
    ? { machines: [{ id: 'local', builtIn: true, name: null, address: '10.0.0.5', services: [] }, { id: 'box-a', name: 'box-a', address: '10.0.0.5', services: [] }, { id: 'box-b', name: 'box-b', address: '10.0.0.6', engineHost: true, roles: ['engine'], services: [] }], services: [], health: { services: {}, machines: {} } }
    : base(rel));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: h }, async (d) => {
    await mount(d);
    assert.ok(d.q('[data-machine="box-a"] [data-device="cpu"]'));
    assert.ok(d.q('[data-machine="box-b"]'), 'the second engine host has its card');
    assert.ok(!d.q('[data-machine="box-b"] [data-device]'));
  });
});

test('member: with two engine cards, one unclaimed engine reading goes to neither', async () => {
  const unclaimed = [{ id: 'workstation-7' }];
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: handler(() => ({ measuredAt: new Date().toISOString(), activity: [], machines: [] })) }, async (d) => {
    const { engineAliasFor } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    assert.equal(engineAliasFor({ isAdmin: false, engines: unclaimed, engineCardCount: 2, cardId: 'a' }), undefined);
    assert.equal(engineAliasFor({ isAdmin: false, engines: unclaimed, engineCardCount: 2, cardId: 'b' }), undefined);
    assert.equal(engineAliasFor({ isAdmin: false, engines: unclaimed, engineCardCount: 1, cardId: 'a' }), unclaimed[0], 'one card and one reading still pair');
    assert.equal(engineAliasFor({ isAdmin: false, engines: [...unclaimed, { id: 'other' }], engineCardCount: 1, cardId: 'a' }), undefined, 'two unclaimed readings are not guessed');
    assert.equal(engineAliasFor({ isAdmin: true, engines: unclaimed, engineCardCount: 2, cardId: 'a', idMap: { 'workstation-7': 'b' } }), undefined, 'an administrator only gets what the list confirms');
    assert.equal(engineAliasFor({ isAdmin: true, engines: unclaimed, engineCardCount: 2, cardId: 'b', idMap: { 'workstation-7': 'b' } }), unclaimed[0]);
  });
});

test('missing data is said plainly and nothing moves: no list, an empty list, no route at all', async () => {
  await run(() => reading(undefined), async (d) => {
    assert.match(note(d, 'no-activity').textContent, /does not say whether a model is busy/);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
  });
  await run(() => reading([]), async (d) => {
    assert.match(note(d, 'nothing').textContent, /^No model activity is reported\.$/);
  });
  await run(() => null, async (d) => {
    assert.match(note(d, 'unavailable').textContent, /does not report live graphics card or processor readings yet/);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
    assert.equal(d.q('[data-devices]'), null);
  });
});

test('an old reading is still shown but nothing moves, and it says why', async () => {
  await run(() => reading(busy('idle', 42), 120), async (d) => {
    assert.doesNotMatch(now(d).textContent, /tok\/s|just finished/, 'an old speed is not said to be just now');
  });
  await run(() => reading(busy('busy'), 120), async (d) => {
    assert.ok(note(d, 'old'));
    assert.match(now(d).textContent, /Busy/);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
    assert.equal(d.q('[data-working]'), null);
  });
});

test('a server whose reading time stops moving loses the motion after a few polls', async () => {
  const frozen = reading(busy('busy'));
  await run(() => frozen, async (d) => {
    // 30 ms polls: the window is 3 polls plus 2 s of slack.
    await d.settle(2400);
    assert.equal(d.qa('[data-engine-flow]').length, 0);
    assert.ok(note(d, 'old'));
  }, { devices: 30, age: 200 });
});

test('reduced motion: a still bar and the same words, nothing animates', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: handler(() => reading(busy('busy'))) }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: /prefers-reduced-motion/.test(q), addEventListener() {}, removeEventListener() {} });
    await mount(d);
    assert.equal(d.qa('[data-engine-flow="still"]').length, 2);
    assert.equal(moving(d), 0);
    assert.equal(d.qa('.animate-engine-flow').length, 0);
    assert.match(now(d).textContent, /Busy/);
  });
});

const slot = (id, extra) => ({ id, working: false, contextUsed: 0, contextSize: 262144, draftAccepted: null, draftGenerated: null, draftReplies: 0, ...extra });
const withSlots = (slots, sharedContext = true) => () => reading([{ ...busy('busy')[0], slots, sharedContext }]);
const row = (d, id) => d.q(`[data-slot-id="${id}"]`);

test('each slot says how full it is and how many drafted tokens it kept; what the engine did not say is "Not measured", never 0', async () => {
  await run(withSlots([
    slot(0, { working: true, contextUsed: 131072, draftAccepted: 60, draftGenerated: 100, draftReplies: 20 }),
    slot(1, { draftAccepted: 1, draftGenerated: 3, draftReplies: 1 }),
    slot(2, { working: null, contextUsed: null, draftReplies: null }),
  ]), async (d) => {
    assert.match(row(d, 0).textContent, /^Slot 1Busy/);
    assert.equal(row(d, 0).querySelector('[data-slot-context]').textContent, '131.1K of 262.1K');
    assert.equal(row(d, 0).querySelector('[role="progressbar"]').getAttribute('aria-valuenow'), '50');
    assert.equal(row(d, 0).querySelector('[data-slot-drafts]').textContent, '60% · last 20 replies');
    assert.match(row(d, 1).textContent, /^Slot 2Idle/);
    assert.equal(row(d, 1).querySelector('[data-slot-context]').textContent, '0 of 262.1K');
    assert.equal(row(d, 1).querySelector('[data-slot-drafts]').textContent, '33% · last reply');
    assert.match(row(d, 2).textContent, /^Slot 3Not measured/);
    assert.equal(row(d, 2).querySelector('[data-slot-context]').textContent, 'Not measured');
    assert.equal(row(d, 2).querySelector('[data-slot-drafts]').textContent, 'Not measured');
    assert.ok(!row(d, 2).querySelector('[role="progressbar"]'), 'no bar without a figure');
    assert.equal(d.q('[data-slots-shared]').textContent, 'The slots share one context of 262.1K tokens.');
    assert.ok(d.q('[data-slots-growing]'), 'a reply being written is not counted yet, and that is said');
  });
});

test('a slot that has not replied has no share yet, slots of their own are not called shared, and an answer without slots draws none', async () => {
  await run(withSlots([slot(0), slot(1)], false), async (d) => {
    assert.equal(row(d, 0).querySelector('[data-slot-drafts]').textContent, 'none yet');
    assert.ok(!d.q('[data-slots-shared]'));
    assert.ok(!d.q('[data-slots-growing]'));
  });
  for (const none of [() => reading(busy('busy')), withSlots([]), withSlots('x'), withSlots([null, { id: -1 }, { id: 'a' }])]) {
    await run(none, async (d) => { assert.ok(d.q('[data-activity]')); assert.ok(!d.q('[data-engine-slots]')); });
  }
});

test('figures that cannot be true are not shown as a share', async () => {
  await run(withSlots([slot(0, { draftAccepted: 9, draftGenerated: 3, draftReplies: 2 }), slot(1, { draftAccepted: 0, draftGenerated: 0, draftReplies: 2 })]), async (d) => {
    for (const id of [0, 1]) assert.equal(row(d, id).querySelector('[data-slot-drafts]').textContent, 'Not measured');
  });
});
