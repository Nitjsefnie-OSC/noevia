'use strict';
// Engine > Live, device readings (W2 of the Engine view plan): per-device bars and readouts from GET /api/engine/devices (the Backend plan's row #8).
// Rendered in jsdom with a fetch stub that records every request (v2-dom-harness.cjs; not a real browser: no layout, colour or real focus handling).
// Fixtures use synthetic names only. Honesty rules under test: null reads "Not measured" (never 0), a machine with no reader says "No device readings yet",
// graphics memory that shares the RAM says "Uses RAM" and is never added to the RAM figure, and a 404 shows nothing new and is not asked again.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const MODELS = () => [
  { name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: false, source: 'cache' },
  { name: 'synth-router', sizeGB: 1.2, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true, sidecarProtected: true },
];
const MACHINES = () => ({
  machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }, { id: 'm2', name: 'Garage box', address: '10.0.0.2', services: ['embedding'] }],
  services: [{ id: 'chatSmart', mode: 'chat', machine: 'local' }, { id: 'embedding', mode: 'reindex', machine: 'm2', model: 'synth-embed-remote' }],
  health: { services: {}, machines: { local: 'up', m2: 'up' } },
});
const STATS = { up: true, tokensPerSecond: 41.2, timeToFirstToken: 0.4, requestCount: 7, cpuPercent: 10, gpuPercent: 50, vramGb: 21.6, memoryGb: 30 };

/** The Backend plan's #8 answer, with synthetic device names. */
/** An ISO-8601 time `sec` seconds ago (the server's `measuredAt`). */
const ago = (sec) => new Date(Date.now() - sec * 1000).toISOString();
const FULL = () => ({
  measuredAt: ago(2),
  machines: [
    { machineId: 'server', name: 'This server', kind: 'server', source: 'local', reason: null, devices: [
      { id: 'igpu0', kind: 'igpu', name: 'Synthetic iGPU', memTotalBytes: 17719517184, memUsedBytes: Math.round(2.4 * GIB), shared: { usedBytes: 411041792, totalBytes: 15572033536 }, sharesMemoryWith: 'ram', utilPct: 12, tempC: 46.5, powerW: 37, powerScope: 'package', clockMhz: 600, link: null },
      { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', memTotalBytes: null, memUsedBytes: null, shared: null, sharesMemoryWith: null, utilPct: null, tempC: 44, powerW: null, powerScope: null, clockMhz: null, link: null },
      { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 31143071744, memUsedBytes: 15860000000 },
      { id: 'cpu', kind: 'cpu', name: 'CPU', utilPct: 12.5 },
    ] },
    { machineId: 'local', name: 'Local engine', kind: 'engine', source: 'none', reason: 'noExporter', devices: [] },
    { machineId: 'm2', name: 'Garage box', kind: 'engine', source: 'none', reason: 'noExporter', devices: [] },
  ],
});
/** What a member gets: the same machines with the reduced device fields only. */
const MEMBER = () => {
  const r = FULL();
  r.machines[0].devices = r.machines[0].devices.map((d) => ({ id: d.id, kind: d.kind, name: d.name, memTotalBytes: d.memTotalBytes ?? null, memUsedBytes: d.memUsedBytes ?? null, sharesMemoryWith: d.sharesMemoryWith ?? null }));
  return r;
};

/** `devices` is what /api/engine/devices answers: an object, a Response from json(...), or null for a 404 (the route is not there). */
function world({ flag = true, role = 'admin', devices = role === 'admin' ? FULL() : MEMBER() } = {}) {
  const st = { models: MODELS(), roles: { smart: 'synth-chat-big' }, machines: MACHINES(), flag, role, devices, hits: 0 };
  st.handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/engine/devices') { st.hits += 1; return st.devices === null ? json({ error: 'not_found' }, 404) : st.devices; }
    if (p === '/api/features') return { flags: { engineView: st.flag, enginePlacementApply: false } };
    if (p === '/api/models/installed') return st.models;
    if (p === '/api/auto-roles') return { configured: true, roles: st.roles };
    if (p === '/api/stats') return STATS;
    if (p === '/api/models/machines') return st.role === 'admin' ? st.machines : json({ error: 'Administrator access is required.' }, 403);
    if (p === '/api/models/inference-budget') return st.role === 'admin' ? { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96 } : json({ error: 'Administrator access is required.' }, 403);
    if (p === '/api/models/assignments') return { admin: st.role === 'admin', services: [{ id: 'decision', model: 'synth-router', state: 'active', canChange: false }] };
    return undefined;
  };
  return st;
}

/** The whole Engine page, once its reads are drawn (`card: false`: there will be no server card, so only a moment is waited). */
async function page(d, { hash = '#/engine/live', card = true } = {}) {
  const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
  clearRequestCache();
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  d.w.location.hash = hash;
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  await d.mount(d.React.createElement(EngineSurface));
  if (card) await d.waitFor(() => server_(d) && d.q('[data-machine]') && !d.q('[data-machines-note]'), { timeout: 60000, what: 'the server card and the machine cards' });
  else await d.settle(250);
}
/** Mounts the Live section alone with short intervals, so polling can be watched in a short time. */
async function live(d, st, { isAdmin = true, devices = 30, age } = {}) {
  const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
  clearRequestCache();
  const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
  await d.mount(d.React.createElement(EngineLive, { isAdmin, models: st.models, intervals: { stats: 600_000, machines: 600_000, slow: 600_000, devices, ...(age ? { age } : {}) } }));
}
const count = (d) => d.requests.filter((r) => r.url.split('?')[0] === '/api/engine/devices').length;
const server_ = (d) => d.q('[data-device-card="server"]');
const dev = (root, id) => root.querySelector(`[data-device="${id}"]`);
/** That an element is not there. Never `assert.equal(element, null)`: when that fails, Node prints the element with everything it links to, which took this file
 * past its memory cap and ended it without a word about the check that failed (noevia#4462). */
const none = (el, message) => assert.ok(el === null, `${message || 'this element should not be there'}${el ? `: ${el.outerHTML.slice(0, 200)}` : ''}`);
const readout = (root, id) => root.querySelector(`[data-readout="${id}"]`)?.querySelector('dd')?.textContent;

// ---------- What it shows (admin) ----------

test('admin: "This server" card with built-in graphics, a second card with only a temperature, RAM and the processor, each with units', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const card = server_(d);
    assert.ok(card, 'the server card');
    assert.match(card.querySelector('[data-slot="card-title"]').textContent, /^This server$/);
    assert.match(card.textContent, /may run on another machine/, 'a line saying these are not necessarily the chat model\'s readings');

    // Built-in graphics: a memory bar (a meter with its numbers in words), then the gauges the server named, each with its unit.
    const igpu = dev(card, 'igpu0');
    assert.match(igpu.textContent, /Synthetic iGPU/);
    assert.match(igpu.textContent, /Built-in graphics/);
    const meter = igpu.querySelector('[role="meter"]');
    assert.ok(meter, 'memory is a meter');
    assert.equal(meter.getAttribute('aria-valuemin'), '0');
    assert.equal(meter.getAttribute('aria-valuemax'), '100');
    assert.equal(meter.getAttribute('aria-valuenow'), '15');
    assert.match(meter.getAttribute('aria-valuetext'), /^2\.4\sGiB of 16\.5\sGiB used \(15%\)$/);
    assert.match(meter.getAttribute('aria-label'), /Synthetic iGPU: memory in use/);
    assert.match(meter.firstElementChild.getAttribute('style'), /width:\s*14\.5/, 'the fill is the real share');
    assert.match(igpu.textContent, /2\.4\sGiB of 16\.5\sGiB used \(15%\)/, 'the same numbers as text beside the bar');
    assert.match(readout(igpu, 'util'), /^12%$/);
    assert.match(readout(igpu, 'temp'), /^46\.5\s°C$/);
    assert.match(readout(igpu, 'power'), /^37\sW \(whole chip\)$/);
    assert.match(readout(igpu, 'clock'), /^600\sMHz$/);

    // The second graphics card reports only a temperature: everything else says so, and nothing is drawn as zero.
    const gpu = dev(card, 'gpu0');
    none(gpu.querySelector('[role="meter"]'), 'no bar without numbers');
    assert.match(gpu.querySelector('[data-row="memory"]').textContent, /Not measured/);
    assert.match(readout(gpu, 'temp'), /^44\s°C$/);
    for (const id of ['util', 'power', 'clock']) assert.equal(readout(gpu, id), 'Not measured', id);
    assert.doesNotMatch(gpu.textContent, /\b0\s?(%|W|MHz|GiB)/);

    // RAM and the processor are named by what they are.
    const ram = dev(card, 'ram');
    assert.match(ram.textContent, /Memory \(RAM\)/);
    assert.match(ram.querySelector('[role="meter"]').getAttribute('aria-valuetext'), /^14\.8\sGiB of 29\sGiB used \(51%\)$/);
    none(ram.querySelector('[data-uses-ram]'));
    const cpu = dev(card, 'cpu');
    assert.match(cpu.textContent, /Processor/);
    assert.match(readout(cpu, 'util'), /^12\.5%$/);
    assert.ok(!cpu.querySelector('[data-row="memory"]'), 'a processor has no memory line');
    assert.equal(cpu.querySelector('[data-busy-bar] [role="meter"]').getAttribute('aria-valuenow'), '13', 'its measured busy share has a bar');
  });
});

test('memory that is part of the RAM says "Uses RAM" and is never added to the RAM figure', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const card = server_(d);
    const note = dev(card, 'igpu0').querySelector('[data-uses-ram]');
    assert.ok(note);
    assert.match(note.textContent, /^Uses RAM\.\sThis memory is part of the computer’s RAM, so it is not added to the RAM figure\.$/);
    assert.equal(card.querySelectorAll('[data-uses-ram]').length, 1, 'only the device that shares RAM says it');
    // The RAM bar is the RAM's own reading: 15.86 GB of 31.14 GB, with nothing of the graphics memory in it.
    const ram = dev(card, 'ram').querySelector('[role="meter"]');
    assert.equal(ram.getAttribute('aria-valuenow'), '51');
    // No total of any kind is shown across devices.
    assert.doesNotMatch(card.textContent, /\b(total|in all|combined)\b/i);
  });
});

test('an engine machine with no reader says "No device readings yet", and so does a second one, each on its own card', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    for (const id of ['local', 'm2']) {
      const card = d.q(`[data-machine="${id}"]`);
      const sec = card.querySelector('[data-devices]');
      assert.equal(sec.getAttribute('data-devices'), 'noReadings', id);
      assert.match(sec.textContent, /No device readings yet/, id);
      assert.equal(sec.querySelector('[data-no-readings]').textContent, 'No device readings yet', `${id}: the sentence stands on its own line`);
      none(card.querySelector('[role="meter"]'), `${id}: no bar, no number, no guess`);
      assert.doesNotMatch(sec.textContent, /\d/, `${id}: not a single number`);
    }
    // The server's readings are on the server's card only, never on an engine machine's.
    assert.equal(d.qa('[data-device-card="server"]').length, 1);
    none(d.q('[data-machine="local"]').querySelector('[data-device="igpu0"]'));
  });
});

test('a machine the server answered with real readings (a later reader) gets its bars on its own card', async () => {
  const st = world();
  st.devices = FULL();
  st.devices.machines[2] = { machineId: 'm2', name: 'Garage box', kind: 'engine', source: 'agent', reason: null, devices: [
    { id: 'gpu0', kind: 'gpu', name: 'Synthetic card', memTotalBytes: 16 * GIB, memUsedBytes: 4 * GIB, sharesMemoryWith: null, utilPct: 80, tempC: 61, powerW: 90, powerScope: 'board', clockMhz: 2400, link: { gen: 4, width: 16 } },
  ] };
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const card = d.q('[data-machine="m2"]');
    assert.match(card.querySelector('[role="meter"]').getAttribute('aria-valuetext'), /^4\sGiB of 16\sGiB used \(25%\)$/);
    assert.match(readout(card, 'power'), /^90\sW$/, 'a power figure that is not the whole chip carries no "whole chip"');
    assert.doesNotMatch(card.textContent, /No device readings yet/);
  });
});

// ---------- Member ----------

test('member: the reduced answer shows names and memory and none of the gauges', async () => {
  const st = world({ role: 'member' });
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const card = server_(d);
    assert.ok(card);
    assert.ok(dev(card, 'igpu0').querySelector('[role="meter"]'));
    assert.ok(dev(card, 'igpu0').querySelector('[data-uses-ram]'), 'the shared-memory note reaches a member');
    assert.equal(card.querySelectorAll('[data-readout]').length, 0, 'no utilisation, temperature, power or clock for a member');
    none(dev(card, 'cpu'), 'a processor has nothing to show a member, so it is left out rather than drawn as a bare heading');
    assert.doesNotMatch(card.textContent, /Busy|Temperature|Power|Clock speed|°C|MHz/);
    // The second graphics card has no memory numbers in the reduced shape: it says so.
    assert.match(dev(card, 'gpu0').textContent, /Not measured/);
    assert.equal(d.qa('[data-machine]').length, 1, 'a member still sees one machine card, and no request for the machines list');
  });
});

// ---------- Degrading ----------

test('a 404 (the switch is off on the server, or the route is not shipped) shows nothing new, says nothing, and is asked once', async () => {
  const st = world({ devices: null });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st);
    await d.waitFor(() => count(d) >= 1, { timeout: 60000, what: 'the first read' });
    await d.settle(400);
    assert.equal(count(d), 1, 'asked once; with 30 ms polling a retry loop would have asked a dozen times');
    none(d.q('[data-device-card]'));
    none(d.q('[data-devices]'));
    none(d.q('[data-devices-note]'), 'no note');
    none(d.q('[data-engine-live] [role="alert"]'), 'no banner');
    assert.doesNotMatch(d.text(), /No device readings yet|Could not read the devices/);
    assert.ok(d.q('[data-machine="local"]'), 'the rest of Live is untouched');
  });
});

test('a 500 is not hammered (a back-off, not a loop), says so quietly, and keeps the screen working', async () => {
  const st = world({ devices: json({ error: 'boom' }, 500) });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 10 });
    await d.waitFor(() => d.q('[data-devices-note]'), { timeout: 60000, what: 'the note about the failed read' });
    const [from, before] = [performance.now(), count(d)];
    for (let i = 0; i < 8; i++) await d.settle(60);
    const took = performance.now() - from;
    // At least four seconds lie between two tries (src/v2/data/poll.ts), however long this half second took.
    const more = count(d) - before;
    assert.ok(more <= Math.floor(took / 4000) + 1, `bounded tries (${more} more in ${Math.round(took)} ms at a 10 ms poll)`);
    assert.match(d.q('[data-devices-note]').textContent, /Could not read the devices right now\./);
    none(d.q('[data-engine-live] [role="alert"]'), 'not an alert');
    none(d.q('[data-device-card]'));
    assert.ok(d.q('[data-machine="local"]'));
  });
});

test('a 403 stops the read for good', async () => {
  const st = world({ devices: json({ error: 'no' }, 403) });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 10 });
    await d.waitFor(() => count(d) >= 1, { timeout: 60000, what: 'the first read' });
    await d.settle(400);
    assert.equal(count(d), 1);
  });
});

test('after good readings a failing read keeps the last ones and says they are stale', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 30 });
    await d.waitFor(() => server_(d) && dev(server_(d), 'igpu0'), { timeout: 60000, what: 'the first readings' });
    st.devices = json({ error: 'boom' }, 500);
    await d.waitFor(() => d.q('[data-devices-note]'), { timeout: 60000, what: 'the note about the failed read' });
    assert.ok(dev(server_(d), 'igpu0'), 'the last readings stay');
    assert.match(d.q('[data-devices-note]').textContent, /Showing the last device readings/);
  });
});

test('a garbled answer (not the devices shape) draws nothing and does not break the page', async () => {
  const st = world({ devices: { hello: 'world' } });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d, { card: false });
    await d.waitFor(() => count(d) >= 1 && d.q('[data-machine="local"]'), { timeout: 60000, what: 'the read and the machine cards' });
    none(d.q('[data-device-card]'));
    none(d.q('[data-devices]'));
    assert.ok(d.q('[data-machine="local"]'));
  });
});

// ---------- The switch and polling ----------

test('switch off: Live is not there and not one request goes to the devices route', async () => {
  const st = world({ flag: false });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d, { card: false });
    none(d.q('[data-engine-live]'));
    assert.equal(count(d), 0);
  });
});

test('the readings are asked for every 10 seconds, not faster', async () => {
  const { LIVE_INTERVALS } = await withDom(server, { role: 'admin', handler: () => undefined }, (d) => d.ssr('/src/v2/surfaces/EngineLive.tsx'));
  assert.equal(LIVE_INTERVALS.devices, 10_000);
});

test('polling asks again while the tab is visible, stops while it is hidden, and carries on when it comes back', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 30 });
    await d.waitFor(() => count(d) >= 4, { timeout: 60000, what: 'four reads while the tab is visible' });
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'hidden', configurable: true });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.settle(60);
    const atHide = count(d);
    await d.settle(300);
    assert.ok(count(d) - atHide <= 1, `no polling while hidden (${count(d) - atHide} more)`);
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'visible', configurable: true });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => count(d) > atHide + 1, { timeout: 60000, what: 'coming back to read straight away and carry on' });
  });
});

test('closing the section stops the polling and leaves no late update behind', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 30 });
    await d.waitFor(() => count(d) >= 2, { timeout: 60000, what: 'two reads' });
    const errors = [];
    const spy = console.error;
    console.error = (...a) => { errors.push(a.join(' ')); };
    try {
      await d.mount(d.React.createElement('p', null, 'closed'));
      await d.settle(40);
      const atClose = count(d);
      await d.settle(300);
      assert.equal(count(d), atClose, 'no request after the section is closed');
      assert.deepEqual(errors, [], 'and no warning about an update after unmount');
    } finally { console.error = spy; }
  });
});

// ---------- Semantics and words ----------

test('the readings add no live region, and the one that speaks the engine state does not change when a reading does', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 30 });
    await d.waitFor(() => server_(d) && dev(server_(d), 'igpu0'), { timeout: 60000, what: 'the first readings' });
    const region = d.q('[data-engine-live]');
    assert.equal(region.querySelectorAll('[aria-live]').length, 1, 'the one W1 region and none for devices');
    none(server_(d).querySelector('[aria-live], [role="status"], [role="alert"]'));
    const before = region.querySelector('[aria-live]').textContent;
    st.devices = FULL();
    st.devices.machines[0].devices[0].utilPct = 91;
    st.devices.machines[0].devices[0].tempC = 71;
    await d.waitFor(() => readout(dev(server_(d), 'igpu0'), 'util') === '91%', { timeout: 60000, what: 'the screen to follow the new reading' });
    assert.equal(region.querySelector('[aria-live]').textContent, before, 'but nothing is announced for it');
  });
});

test('every bar is a meter with a name, a number and its words; headings and lists give a screen reader an outline; nothing is pressable', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const card = server_(d);
    const meters = [...card.querySelectorAll('[role="meter"]')];
    assert.equal(meters.length, 4, 'built-in graphics memory and busy, RAM memory, processor busy');
    for (const m of meters) {
      assert.ok(m.getAttribute('aria-label'));
      const now = Number(m.getAttribute('aria-valuenow'));
      assert.ok(Number.isInteger(now) && now >= 0 && now <= 100);
      // A busy bar's words are its name ("How busy ... is"); its value is the percentage alone.
      assert.match(m.getAttribute('aria-valuetext'), m.closest('[data-busy-bar]') ? /\d\s?%$/ : /.{6,}/);
    }
    assert.ok(card.querySelector('section[aria-label]'), 'the devices part is a labelled region');
    assert.ok(card.querySelector('h3'), 'a heading');
    assert.ok(card.querySelector('ul > li[data-device]'), 'devices are a list');
    assert.ok(card.querySelectorAll('dl dt').length >= 5, 'readings are terms and values');
    assert.equal(card.querySelectorAll('button, a, input, select').length, 0, 'read only');
    assert.equal(d.q('[data-engine-live]').querySelectorAll('[class*="fg-subtle"]').length, 0, 'no text-fg-subtle on the Live section');
    assert.equal(d.qa('[class*="backdrop-blur"], [class*="blur-"]').length, 0, 'no glass');
  });
});

test('Live devices are translated: the German catalogue carries the card, numbers follow the language, units are the language\'s', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler, language: 'de-DE' }, async (d) => {
    await page(d);
    // The German catalogue is a lazy chunk; on a busy host it can arrive after the first render, so wait for it (bounded) instead of guessing a delay.
    const { whenReady } = await d.ssr('/src/v2/i18n/registry.ts');
    await whenReady('de-DE', 30000);
    await d.waitFor(() => /^Dieser Server$/.test(server_(d)?.querySelector('[data-slot="card-title"]')?.textContent || ''), { timeout: 30000, what: 'the German card title' });
    const card = server_(d);
    assert.match(card.querySelector('[data-slot="card-title"]').textContent, /^Dieser Server$/);
    const text = card.textContent;
    assert.match(text, /Integrierte Grafik/);
    assert.match(text, /Arbeitsspeicher \(RAM\)/);
    assert.match(text, /Nutzt den Arbeitsspeicher/);
    assert.match(text, /Nicht gemessen/);
    assert.doesNotMatch(text, /This server|Built-in graphics|Not measured|Uses RAM/);
    assert.match(dev(card, 'igpu0').querySelector('[role="meter"]').getAttribute('aria-valuetext'), /^2,4\sGiB von 16,5\sGiB belegt \(15\s%\)$/);
    assert.match(readout(dev(card, 'igpu0'), 'temp'), /^46,5\s°C$/);
    assert.match(d.q('[data-machine="local"] [data-devices]').textContent, /Noch keine Gerätemesswerte/);
  });
});

test('all nine catalogues carry every device string, with the same placeholders, and none names a hardware product', () => {
  const dir = path.join(__dirname, '../../src/v2/i18n/engine');
  const KEYS = (text) => [...text.matchAll(/^\s*"(engine\.dev\.[A-Za-z0-9.]+)":\s*"((?:[^"\\]|\\.)*)",?$/gm)].map((m) => [m[1], JSON.parse(`"${m[2]}"`)]);
  const en = new Map(KEYS(fs.readFileSync(path.join(dir, 'en-GB.ts'), 'utf8')));
  assert.ok(en.size >= 30, `the English catalogue has the device strings (${en.size})`);
  const holes = (s) => [...new Set(s.match(/\{[A-Za-z0-9_]+\}/g) || [])].sort().join(',');
  for (const loc of ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const mine = new Map(KEYS(fs.readFileSync(path.join(dir, `${loc}.ts`), 'utf8')));
    for (const [key, english] of en) {
      assert.ok(mine.has(key), `${loc} has ${key}`);
      assert.ok(mine.get(key).trim(), `${loc} ${key} is not empty`);
      assert.equal(holes(mine.get(key)), holes(english), `${loc} ${key} has the same placeholders`);
    }
  }
  for (const [key, text] of en) assert.doesNotMatch(text, /nvidia|\bamd\b|intel|radeon|geforce|\bgtx\b|\brtx\b|\bb50\b/i, `${key} names no hardware product`);
  for (const key of ['engine.dev.noneWhy', 'engine.dev.none']) assert.ok(en.has(key));
  assert.equal(en.get('engine.dev.none'), 'No device readings yet');
});

test('the settings list words the second switch in all nine languages', () => {
  const dir = path.join(__dirname, '../../src/shared/i18n/settings');
  for (const loc of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const text = fs.readFileSync(path.join(dir, `${loc}.ts`), 'utf8');
    assert.match(text, /'features\.item\.enginePlacementApply\.label': "[^"]+"/, loc);
    assert.match(text, /'features\.item\.enginePlacementApply\.description': "[^"]+"/, loc);
  }
});

// ---------- R2 of the review of #202: the cap is for the bar only ----------

test('R2: memory used larger than the total says the figures disagree, with the real numbers, and never shows a capped 100%', async () => {
  const reading = FULL();
  reading.machines[0].devices[0].memUsedBytes = 20 * GIB; // the total is 16.5 GiB
  const st = world({ devices: reading });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const igpu = dev(server_(d), 'igpu0');
    const text = igpu.querySelector('[data-row="memory"]').textContent;
    assert.match(text, /Figures disagree: 20\sGiB of 16\.5\sGiB/, 'the real numbers, in words');
    assert.doesNotMatch(text, /\b100\s?%/, 'not a capped 100 % shown as if true');
    assert.doesNotMatch(text, /\bused\b.*\(/, 'no "used (n%)" claim either');
    const meter = igpu.querySelector('[role="meter"]');
    assert.equal(meter.getAttribute('aria-valuenow'), '100', 'the bar is capped at full');
    assert.match(meter.getAttribute('aria-valuetext'), /^Figures disagree: 20\sGiB of 16\.5\sGiB$/, 'a screen reader hears the same words');
    assert.match(meter.firstElementChild.getAttribute('style'), /width:\s*100%/, 'and never wider than the track');
    // A device whose figures agree still reads as before.
    assert.match(dev(server_(d), 'ram').querySelector('[data-row="memory"]').textContent, /14\.8\sGiB of 29\sGiB used \(51%\)/);
  });
});

// ---------- R3 of the review of #202: how old the readings are, and a plain mark when they are frozen ----------

/** A clock that stands still for one test (only `Date`; timers run on). The checks below are about seconds: on a busy machine a "29 s old" reading was 30 s old
 * by the time it was drawn (noevia#4462). */
const stopClock = (t) => { t.mock.timers.enable({ apis: ['Date'], now: Date.now() }); };
const ageText = (d) => d.q('[data-devices-age]')?.textContent;
const fillOf = (d) => d.q('[data-device-card="server"] [role="meter"]');

test('R3: a fresh reading says how old it is ("Updated 12 s ago") and is not marked stale', async (t) => {
  stopClock(t);
  const reading = FULL(); reading.measuredAt = ago(12);
  const st = world({ devices: reading });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    assert.match(ageText(d), /^Updated 12 s ago$/);
    none(d.q('[data-devices-stale]'), 'no stale note');
    assert.equal(fillOf(d).hasAttribute('data-stale'), false, 'the bars are drawn as usual');
    assert.ok(fillOf(d).firstElementChild.className.includes('h-full'), 'a full-height fill');
    assert.equal(d.q('[data-device-card="server"] [data-devices]').hasAttribute('data-stale'), false);
    assert.equal(d.qa('[data-engine-live] [aria-live], [data-engine-live] [role="status"]:not(.sr-only)').filter((e) => e.contains(d.q('[data-devices-age]'))).length, 0, 'the age is not in a live region');
  });
});

test('R3: a reading older than 30 s (frozen on the server) is marked "Stale reading" and its bars are muted, with the numbers still there', async (t) => {
  stopClock(t);
  const reading = FULL(); reading.measuredAt = ago(45);
  const st = world({ devices: reading });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    assert.match(ageText(d), /^Updated 45 s ago$/);
    assert.match(d.q('[data-devices-stale]').textContent, /^Stale reading/);
    const meter = fillOf(d);
    assert.equal(meter.getAttribute('data-stale'), 'true', 'the bar is drawn muted');
    assert.ok(meter.firstElementChild.className.includes('h-1') && !meter.firstElementChild.className.includes('h-full'), 'the fill is muted: a thin line, same tone');
    assert.ok(meter.firstElementChild.className.includes('bg-seg-model'), 'the tone is kept (3:1 against the track)');
    assert.match(dev(server_(d), 'igpu0').textContent, /2\.4\sGiB of 16\.5\sGiB used/, 'the last figures are still shown in words');
    assert.equal(server_(d).querySelector('[data-devices]').getAttribute('data-stale'), 'true');
  });
});

test('R3: a minutes-old reading says minutes; exactly at the limit is still live', async (t) => {
  stopClock(t);
  const reading = FULL(); reading.measuredAt = ago(150);
  const st = world({ devices: reading });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    assert.match(ageText(d), /^Updated 2 min ago$/);
    assert.ok(d.q('[data-devices-stale]'));
  });
  const edge = FULL(); edge.measuredAt = ago(29);
  const st2 = world({ devices: edge });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st2.handler }, async (d) => {
    await page(d);
    none(d.q('[data-devices-stale]'), '29 s is not stale');
  });
});

test('R3: no measuredAt, or one that cannot be read, shows nothing about age and is not marked stale (no guessing)', async () => {
  for (const bad of [undefined, null, '', 'yesterday-ish', '2026-13-45T99:99:99Z']) {
    const reading = FULL(); if (bad === undefined) delete reading.measuredAt; else reading.measuredAt = bad;
    const st = world({ devices: reading });
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
      await page(d);
      assert.ok(dev(server_(d), 'igpu0'), `readings still drawn (${String(bad)})`);
      none(d.q('[data-devices-age]'), `no age for ${String(bad)}`);
      none(d.q('[data-devices-stale]'), `no stale mark for ${String(bad)}`);
      assert.equal(fillOf(d).hasAttribute('data-stale'), false);
    });
  }
});

test('R3: the age moves on by itself and crosses into stale without a new poll', async (t) => {
  stopClock(t);
  // #387: the age ticks every `age` ms and each tick re-renders the whole section. At 40 ms a loaded machine never finished one render before the next tick, so React's act()
  // queue never drained (a livelock that grew to GBs). 250 ms leaves time for a render and still crosses the 30 s line well inside the wait below; the assertions are unchanged.
  const reading = FULL(); reading.measuredAt = ago(29.6);
  const st = world({ devices: reading });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 600_000, age: 250 });
    for (let i = 0; i < 1000 && !(server_(d) && dev(server_(d), 'igpu0')); i++) await d.settle(20);
    assert.ok(dev(server_(d), 'igpu0'));
    none(d.q('[data-devices-stale]'), 'live at first');
    t.mock.timers.tick(1000);
    await d.waitFor(() => d.q('[data-devices-stale]'), { timeout: 8000, what: 'the age to cross into stale' });
    assert.ok(d.q('[data-devices-stale]'), 'stale a moment later, with the server asked only once');
    assert.equal(count(d), 1);
    assert.equal(fillOf(d).getAttribute('data-stale'), 'true');
  });
});

// ---------- R4 of the review of #202: the server card does not wait for, or depend on, the machines list ----------

test('R4: an admin whose machines list failed still gets the "This server" card, with a plain note for the part that failed', async () => {
  const st = world();
  st.machines = json({ error: 'boom' }, 500);
  const base = st.handler;
  st.handler = (rel, ...rest) => (rel.split('?')[0] === '/api/models/machines' ? st.machines : base(rel, ...rest));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 600_000 });
    await d.waitFor(() => server_(d) && dev(server_(d), 'igpu0') && (d.q('[data-machines-note]')?.textContent === 'Machines list unavailable'), { timeout: 60000, what: 'the server card and the note' });
    const card = server_(d);
    assert.ok(card, 'the server card is there');
    assert.ok(dev(card, 'igpu0'), 'with its readings');
    const note = d.q('[data-machines-note]');
    assert.ok(note, 'a note for the part that failed');
    assert.match(note.textContent, /^Machines list unavailable$/);
    assert.equal(d.qa('[data-machine]').length, 0, 'no machine cards are made up while the list is missing');
    assert.doesNotMatch(d.text(), /Reading machines/);
  });
});

test('R4: while the machines list is still loading, the "This server" card is already there, with "Reading machines…" beside it', async () => {
  const st = world();
  const base = st.handler;
  st.handler = (rel, ...rest) => (rel.split('?')[0] === '/api/models/machines' ? new Promise(() => {}) : base(rel, ...rest));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 600_000 });
    await d.waitFor(() => server_(d) && dev(server_(d), 'igpu0') && (d.q('[data-machines-note]')), { timeout: 60000, what: 'the server card and the note' });
    assert.ok(dev(server_(d), 'igpu0'), 'the server card is not held back by the slow list');
    assert.match(d.q('[data-machines-note]').textContent, /^Reading machines…$/);
    assert.equal(d.qa('[data-machine]').length, 0);
  });
});

test('R4: when the devices route has nothing (404) and the machines list failed, there is the one note and no card (no crash, no empty card)', async () => {
  const st = world({ devices: null });
  const base = st.handler;
  st.handler = (rel, ...rest) => (rel.split('?')[0] === '/api/models/machines' ? json({ error: 'boom' }, 500) : base(rel, ...rest));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 600_000 });
    await d.waitFor(() => count(d) >= 1 && /unavailable/.test(d.q('[data-machines-note]')?.textContent || ''), { timeout: 60000, what: 'the note' });
    none(server_(d));
    assert.match(d.q('[data-machines-note]').textContent, /Machines list unavailable/);
  });
});

test('R4: once the slow machines list arrives the note goes and the machine cards come in beside the same server card', async () => {
  const st = world();
  let release;
  const gate = new Promise((r) => { release = r; });
  const base = st.handler;
  st.handler = (rel, ...rest) => (rel.split('?')[0] === '/api/models/machines' ? gate.then(() => st.machines) : base(rel, ...rest));
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await live(d, st, { devices: 600_000 });
    await d.waitFor(() => server_(d) && dev(server_(d), 'igpu0') && (d.q('[data-machines-note]')), { timeout: 60000, what: 'the server card and the note' });
    assert.match(d.q('[data-machines-note]').textContent, /Reading machines/);
    const card = server_(d);
    assert.ok(card);
    release();
    await d.waitFor(() => !d.q('[data-machines-note]') && d.q('[data-machine="m2"]'), { timeout: 60000, what: 'the machine cards' });
    none(d.q('[data-machines-note]'), 'the note is gone');
    assert.ok(d.q('[data-machine="local"]') && d.q('[data-machine="m2"]'), 'the machine cards are in');
    assert.equal(d.qa('[data-device-card="server"]').length, 1, 'one server card, not two');
  });
});

test('test harness guards: a memory cap and a body deadline exist and are below the runner timeout', () => {
  const { RSS_CAP_MB, BODY_DEADLINE_MS } = require('./v2-dom-harness.cjs');
  assert.ok(RSS_CAP_MB > 0 && RSS_CAP_MB <= 4096, 'resident memory is capped');
  assert.ok(BODY_DEADLINE_MS > 0 && BODY_DEADLINE_MS < 120000, 'a body gives up before the runner does');
});

test('a 404 from the devices endpoint is asked once and memory stays bounded while the section keeps polling', async () => {
  const st = world();
  const before = process.memoryUsage().heapUsed;
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: (rel, m, b, r) => (rel.split('?')[0] === '/api/engine/devices' ? undefined : st.handler(rel, m, b, r)) }, async (d) => {
    await live(d, st, { devices: 20 });
    await d.waitFor(() => count(d) >= 1, { timeout: 60000, what: 'the first read' });
    await d.settle(600);
    assert.equal(count(d), 1, 'a 404 is not asked again');
    assert.ok(d.requests.length < 200, `requests stay bounded (${d.requests.length})`);
  });
  const grown = (process.memoryUsage().heapUsed - before) / 1048576;
  assert.ok(grown < 400, `heap grew ${Math.round(grown)} MB`);
});
