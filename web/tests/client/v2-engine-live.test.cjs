'use strict';
// Engine > Live (W1 of the Engine view plan): a read-only section behind the server's `engineView` switch, built from routes the server already has.
// Rendered in jsdom with a fetch stub that records every request (v2-dom-harness.cjs; not a real browser: no layout, colour or real focus handling).
// Fixtures use synthetic names only. The System one chip is keyed on the server's system flag, never on a name.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = () => [
  { name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: false, source: 'cache' },
  { name: 'synth-chat-fast', sizeGB: 9.4, loaded: false, labels: [], maxContext: 65536, suggested: false, source: 'cache' },
  { name: 'synth-router', sizeGB: 1.2, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true, sidecarProtected: true },
  { name: 'Synthetic-System-One-Lookalike', sizeGB: 2.2, loaded: true, labels: [], maxContext: 16384, suggested: false, source: 'cache' },
];
const MACHINES = () => ({
  machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }, { id: 'm2', name: 'Garage box', address: '10.0.0.2', services: ['embedding', 'vision'] }],
  services: [
    { id: 'chatFast', mode: 'chat', machine: 'local' }, { id: 'chatSmart', mode: 'chat', machine: 'local' }, { id: 'decision', mode: 'deployment', machine: 'local' },
    { id: 'embedding', mode: 'reindex', machine: 'm2', model: 'synth-embed-remote' }, { id: 'vision', mode: 'chat', machine: 'm2', model: 'synth-vision-remote' },
  ],
  health: { services: {}, machines: { local: 'up', m2: 'unreachable' } },
});
const STATS = { up: true, tokensPerSecond: 41.2, timeToFirstToken: 0.4, requestCount: 7, cpuPercent: 10, gpuPercent: 50, vramGb: 21.6, memoryGb: 30 };

/** `off` names routes that answer 500; `flag` is the engineView switch. A route that is not listed answers 404. */
function world({ flag = true, off = [], stats = STATS, role = 'admin' } = {}) {
  const st = { models: MODELS(), roles: { fast: 'synth-chat-fast', smart: 'synth-chat-big' }, stats, machines: MACHINES(), flag, off: new Set(off), role };
  st.handler = (rel) => {
    const path = rel.split('?')[0];
    if (st.off.has(path)) return json({ error: 'boom' }, 500);
    if (path === '/api/features') return { flags: { engineView: st.flag } };
    if (path === '/api/models/installed') return st.models;
    if (path === '/api/auto-roles') return { configured: true, roles: st.roles };
    if (path === '/api/stats') return st.stats;
    if (path === '/api/models/machines') return st.role === 'admin' ? st.machines : json({ error: 'Administrator access is required.' }, 403);
    if (path === '/api/models/inference-budget') return st.role === 'admin' ? { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96 } : json({ error: 'Administrator access is required.' }, 403);
    if (path === '/api/models/assignments') return { admin: st.role === 'admin', services: [{ id: 'embedding', model: 'synth-embed-remote', state: 'active', canChange: false }, { id: 'reranker', model: null, state: 'off', canChange: false }, { id: 'decision', model: 'synth-router', state: 'active', canChange: false }] };
    return undefined;
  };
  return st;
}

// Waiting is for an outcome, never for a time: a loaded host runs timers and renders late, so a fixed pause that is enough on a quiet one is not on a busy one (#3888).
// `quiet` resolves once every request the page made has been answered and a further turn of React finds nothing new in flight or asked for.
async function quiet(d) {
  const asked = () => d.requests.length;
  const before = global.fetch;
  if (!before.__tracked) {
    let inflight = 0;
    const wrapped = async (...a) => { inflight++; try { return await before(...a); } finally { inflight--; } };
    wrapped.__tracked = true; wrapped.inflight = () => inflight;
    global.fetch = wrapped;
  }
  let last = -1;
  await d.waitFor(() => {
    const idle = global.fetch.inflight ? global.fetch.inflight() === 0 : true;
    const same = asked() === last;
    last = asked();
    return idle && same;
  }, { what: 'the page to finish loading', interval: 60 });
}
async function page(d, hash = '#/engine/live') {
  const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
  clearRequestCache();
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  d.w.location.hash = hash;
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const wrapped = global.fetch; const inflight = (() => { let n = 0; const w = async (...a) => { n++; try { return await wrapped(...a); } finally { n--; } }; w.__tracked = true; w.inflight = () => n; return w; })();
  global.fetch = inflight;
  await d.mount(d.React.createElement(EngineSurface));
  await quiet(d);
}
const card = (d, id) => d.q(`[data-machine="${id}"]`);
const chipsOf = (el, name) => [...el.querySelectorAll(`[data-model="${name}"] [data-chip]`)].map((c) => c.getAttribute('data-chip'));
const paths = (d) => d.requests.map((r) => r.url.split('?')[0]);

// ---------- The switch ----------

test('switch off (and unknown): nothing about Live is visible, its address falls back to the model list, and it asks for nothing of its own', async () => {
  for (const flag of [false, undefined]) {
    const st = world({ flag });
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: flag === undefined ? (rel) => (rel.startsWith('/api/features') ? json({ error: 'nope' }, 404) : st.handler(rel)) : st.handler }, async (d) => {
      await page(d);
      assert.equal(d.q('[data-engine-live]'), null);
      assert.equal(d.q('[data-section="live"]'), null, 'no Live button in the page navigation');
      assert.doesNotMatch(d.text(), /Live/);
      assert.ok(d.q('[data-section="models"][aria-current="page"]'), 'the address lands on the model list');
      assert.ok(d.q('[data-model="synth-chat-big"]'), 'the model list is there');
      const own = paths(d).filter((p) => ['/api/models/assignments', '/api/models/inference-budget'].includes(p));
      assert.deepEqual(own, [], 'no request that only Live makes');
      // The tile row is Live's; the page's own strip is still the model list's.
      assert.equal(d.qa('dl').length, 0);
    });
  }
});

test('switch on: Live is in the navigation, and a member sees it too', async () => {
  for (const role of ['admin', 'member']) {
    const st = world({ role });
    await withDom(server, { role, hash: '#/engine', handler: st.handler }, async (d) => {
      await page(d, '#/engine');
      const btn = d.q('[data-section="live"]');
      assert.ok(btn, `${role}: the Live button`);
      await d.click(btn);
      await d.waitFor(() => d.q('[data-engine-live]'), { what: 'the Live section' });
      assert.ok(d.q('[data-engine-live]'));
      assert.equal(d.q('[data-section="live"]').getAttribute('aria-current'), 'page');
    });
  }
});

// ---------- What it shows ----------

test('admin: tiles, machine cards, memory bar with text values, and role chips', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const text = d.q('[data-engine-live]').textContent;
    assert.match(text, /Running/);
    assert.match(text, /41\.2 tok\/s/);
    assert.match(text, /7 requests/);
    assert.match(text, /Waiting now:\s*Not measured/, 'the queue is not something an existing route says');
    assert.match(text, /20\.1\sGiB of 24\sGiB/, 'memory in use against the budget the server reports');
    // One reading is no line: the tile says it is collecting readings instead of drawing a blip (the full line is in the next test).
    assert.equal(d.q('svg[role="img"]'), null, 'no sparkline from a single reading');
    assert.match(d.q('[data-spark-collecting]').textContent, /Collecting readings/);

    const local = card(d, 'local');
    assert.match(local.textContent, /Primary host/);
    assert.doesNotMatch(local.textContent, /This machine/);
    assert.match(local.textContent, /Up/);
    const bar = local.querySelector('[role="img"][aria-label^="Memory on Primary host"]');
    assert.ok(bar, 'the memory bar is an image with a text equivalent');
    const label = bar.getAttribute('aria-label');
    assert.match(label, /Model files: 19\.1\sGiB \(Estimate\)/);
    assert.match(label, /Other in use: .* \(Estimate\)/);
    assert.match(label, /Budget: 24\sGiB/);
    assert.ok(bar.querySelector('[data-seg="files"]'));
    const legend = [...local.querySelectorAll('[data-legend]')].map((n) => n.textContent);
    assert.ok(legend.some((x) => /Model files: 19\.1\sGiB \(Estimate\)/.test(x)), 'the legend carries the same numbers as text');

    // Role chips come from the roles and assignments the server reports.
    assert.deepEqual(chipsOf(local, 'synth-chat-big'), ['smart']);
    assert.deepEqual(chipsOf(local, 'synth-chat-fast'), ['fast']);
    assert.match(local.querySelector('[data-model="synth-chat-fast"]').textContent, /Not loaded/);
    assert.deepEqual(chipsOf(local, 'synth-router'), ['decision', 'system'], 'System one is the server flag on that model');
    assert.deepEqual(chipsOf(local, 'Synthetic-System-One-Lookalike'), [], 'a system-sounding name without the flag gets no chip');
    assert.equal(d.qa('[data-chip="system"]').length, 1, 'exactly one System one chip on the page');
    assert.match(local.querySelector('[data-chip="system"]').textContent, /System one/);

    // A machine with no readings says so instead of drawing a bar.
    const remote = card(d, 'm2');
    assert.match(remote.textContent, /Garage box/);
    assert.match(remote.textContent, /Cannot be reached/);
    assert.match(remote.textContent, /This machine reports no memory readings\./);
    assert.equal(remote.querySelector('[role="img"][aria-label^="Memory on"]'), null);
    assert.deepEqual(chipsOf(remote, 'synth-embed-remote'), ['embedding']);
    assert.deepEqual(chipsOf(remote, 'synth-vision-remote'), ['vision']);
    assert.doesNotMatch(remote.textContent, /Not loaded/, 'whether a model on another machine is loaded is not known here');
  });
});

test('values the server cannot measure say "Not measured", never zero', async () => {
  const st = world({ stats: { up: true, tokensPerSecond: null, timeToFirstToken: null, requestCount: null, vramGb: null } });
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const tiles = d.qa('[data-engine-live] dl > div').map((n) => n.textContent);
    assert.equal(tiles.length, 4);
    assert.match(tiles[1], /No active reply/, 'up and nothing generating reads as No active reply');
    assert.match(tiles[2], /Not measured/);
    assert.match(tiles[3], /Not measured/);
    assert.doesNotMatch(tiles.join(' '), /\b0\s(requests|tok\/s|GiB)/);
    assert.equal(d.q('svg[role="img"]'), null, 'nothing measured: no line');
    assert.match(d.q('[data-spark-collecting]').textContent, /Collecting readings/);
    const tip = [...d.qa('[data-engine-live] [title]')].find((n) => n.getAttribute('title') === 'Not measured on this machine');
    assert.ok(tip, 'the tooltip says why');
    // With nothing measured, the machine's memory shows the model files alone (an estimate) and no "other" number.
    assert.match(card(d, 'local').querySelector('[role="img"][aria-label^="Memory on"]').getAttribute('aria-label'), /Other in use: Not measured/);
  });
});

test('the speed line is drawn once enough readings exist, and says its numbers in words (R2; gaps are tested in engine-live-parse)', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: st.models, intervals: { stats: 200, machines: 600_000, slow: 600_000 } }));
    // The line joins only readings closer together than a few polls and waits for ten polls of span (both counted in real time), so the poll interval must be
    // long enough that a loaded host stalling for a moment does not split the run (#3888); the wait below ends when the line is drawn, not after a set time.
    await d.waitFor(() => d.q('[data-spark-collecting]'), { what: 'the collecting note' });
    assert.equal(d.q('svg[role="img"]'), null, 'only a few readings so far: still collecting');
    // Each wait ends React's act scope, which is what draws the readings that arrived in it: a run of short waits is a run of separate readings.
    const spark = await d.waitFor(() => d.q('svg[role="img"]'), { what: 'enough readings for the line', interval: 50, timeout: 60000 });
    assert.ok(spark, 'enough readings: the line is drawn');
    assert.equal(d.q('[data-spark-collecting]'), null);
    assert.match(spark.getAttribute('aria-label'), /Reply speed over the last 5 minutes: now 41\.2 tok\/s, lowest 41\.2 tok\/s, highest 41\.2 tok\/s/);
    assert.match(d.q('[data-engine-live]').textContent, /Lowest 41\.2 tok\/s · highest 41\.2 tok\/s/);
  });
});

test('System one chip: only the server flag makes it, and a flagged model gets it whatever it is called', async () => {
  const st = world();
  st.models = [
    { name: 'plain-name-model', sizeGB: 1, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true },
    { name: 'System-One-Router', sizeGB: 1, loaded: true, labels: [], maxContext: 8192, suggested: false },
    { name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 8192, suggested: false },
  ];
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const local = card(d, 'local');
    assert.deepEqual(chipsOf(local, 'plain-name-model'), ['system']);
    assert.deepEqual(chipsOf(local, 'System-One-Router'), []);
  });
});

test('member: the same section without the machines (the server refuses them), this server as one card, and a note saying so', async () => {
  const st = world({ role: 'member' });
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    assert.ok(d.q('[data-engine-live]'));
    assert.match(d.q('[data-engine-live]').textContent, /Administrators also see each machine/);
    assert.equal(paths(d).includes('/api/models/machines'), false, 'a member never asks for the machines');
    assert.match(d.q('[data-engine-live]').textContent, /41\.2 tok\/s/);
    const local = card(d, 'local');
    assert.ok(local, "this server's own card");
    assert.deepEqual(chipsOf(local, 'synth-chat-big'), ['smart']);
    assert.equal(d.qa('[data-machine]').length, 1);
    assert.match(d.q('[data-engine-live]').textContent, /Running/);
    // R5: the card's own state comes from the engine reading, so it agrees with the Running tile instead of saying "Not measured" beside it.
    const head = local.querySelector('[data-slot="card-header"]').textContent;
    assert.match(head, /Running/);
    assert.doesNotMatch(head, /Not measured/);
    // The budget is an administrator's number: without it the tile shows what is in use and no "of".
    assert.doesNotMatch(d.q('[data-engine-live]').textContent, /GiB of /);
  });
});

test("a member's single server card takes its state from the engine reading, so it never says 'Not measured' beside a Running tile (R5)", async () => {
  for (const [up, word] of [[true, /Running/], [false, /Not running/]]) {
    const st = world({ role: 'member', stats: { ...STATS, up, tokensPerSecond: up ? 41.2 : null } });
    await withDom(server, { role: 'member', hash: '#/engine/live', handler: st.handler }, async (d) => {
      await page(d);
      const head = card(d, 'local').querySelector('[data-slot="card-header"]').textContent;
      assert.match(head, word);
      assert.doesNotMatch(head, /Not measured/);
      assert.ok(card(d, 'local').querySelector('[data-slot="card-header"] [aria-hidden]'), 'the dot is decoration: the words carry the state');
    });
  }
  // Nothing read yet or the stats route failing: the card still says "Not measured" (nothing to derive it from).
  const failed = world({ role: 'member', off: ['/api/stats'] });
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: failed.handler }, async (d) => {
    await page(d);
    assert.match(card(d, 'local').querySelector('[data-slot="card-header"]').textContent, /Not measured/);
  });
  // An administrator's card still uses the machines route's own word.
  const admin = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: admin.handler }, async (d) => {
    await page(d);
    assert.match(card(d, 'local').querySelector('[data-slot="card-header"]').textContent, /Up$/);
  });
});

test('one route failing degrades only its card', async () => {
  // The machines route fails: the tiles and the models are untouched, the machines section says so.
  {
    const st = world({ off: ['/api/models/machines'] });
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
      await page(d);
      const text = d.q('[data-engine-live]').textContent;
      assert.match(text, /Running/);
      assert.match(text, /41\.2 tok\/s/);
      assert.match(text, /Machines list unavailable/);
      assert.equal(d.qa('[data-machine]').length, 0);
    });
  }
  // The stats route fails: the tiles say "Not measured" with an alert, the machine cards are untouched.
  {
    const st = world({ off: ['/api/stats'] });
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
      await page(d);
      const tiles = d.qa('[data-engine-live] dl > div').map((n) => n.textContent);
      assert.match(tiles[0], /Not measured/);
      assert.ok(d.q('[data-engine-live] [role="alert"]'));
      assert.ok(card(d, 'local') && card(d, 'm2'), 'both machine cards are still there');
      assert.deepEqual(chipsOf(card(d, 'local'), 'synth-chat-big'), ['smart']);
    });
  }
  // Roles and assignments fail: the machines still list their models; only the chips those two routes carry go missing.
  {
    const st = world({ off: ['/api/auto-roles', '/api/models/assignments'] });
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
      await page(d);
      const local = card(d, 'local');
      assert.ok(local.querySelector('[data-model="synth-chat-big"]'));
      assert.deepEqual(chipsOf(local, 'synth-chat-big'), []);
      assert.deepEqual(chipsOf(card(d, 'm2'), 'synth-embed-remote'), ['embedding'], 'remote chips come from the machines route');
    });
  }
});

test('stats failing after a good reading keeps the last reading and says it is stale', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { LIVE_INTERVALS } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    assert.ok(LIVE_INTERVALS.stats >= 1000 && LIVE_INTERVALS.machines >= 10_000 && LIVE_INTERVALS.slow >= 30_000, 'sane intervals');
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    const { fetchStats } = await d.ssr('/src/shared/api.ts');
    assert.equal(typeof fetchStats, 'function');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: st.models, intervals: { stats: 40, machines: 40, slow: 40 } }));
    await d.waitFor(() => /41\.2 tok\/s/.test(d.text()), { what: 'the first reading' });
    st.off.add('/api/stats');
    await d.waitFor(() => /Showing the last reading/.test(d.text()), { what: 'the stale note' });
    assert.match(d.text(), /41\.2 tok\/s/, 'the last reading stays');
  });
});

// ---------- Polling ----------

test('polling asks again while the tab is visible and stops while it is hidden', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: st.models, intervals: { stats: 30, machines: 30, slow: 600_000 } }));
    const count = () => d.requests.filter((r) => r.url === '/api/stats').length;
    await d.waitFor(() => count() >= 4, { what: 'four polls while visible' });
    const whileVisible = count();
    assert.ok(whileVisible >= 4, `polled while visible (${whileVisible})`);
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'hidden', configurable: true });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.settle(60);
    const atHide = count();
    await d.settle(300);
    assert.ok(count() - atHide <= 1, `no polling while hidden (${count() - atHide} more)`);
    const machinesAtHide = d.requests.filter((r) => r.url.startsWith('/api/models/machines')).length;
    await d.settle(150);
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/models/machines')).length, machinesAtHide, 'the machines are not asked while hidden either');
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'visible', configurable: true });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => count() > atHide + 1, { what: 'polling to resume' });
    assert.ok(count() > atHide + 1, 'coming back reads straight away and carries on');
  });
});

const setVisibility = (d, state) => {
  Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => state });
  d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
};
const installedReads = (d) => d.requests.filter((r) => r.url.split('?')[0] === '/api/models/installed').length;

test('the model list is read again while Live is open, so Free and Other-in-use follow an idle unload; it pauses when hidden and stops on unmount (R1)', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    // The page hands over its own (soon stale) copy of the list; the section keeps its own fresh one.
    const stale = JSON.parse(JSON.stringify(st.models));
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: stale, intervals: { stats: 600_000, machines: 40, slow: 600_000 } }));
    const barLabel = () => card(d, 'local')?.querySelector('[role="img"][aria-label^="Memory on"]')?.getAttribute('aria-label') ?? '';
    await d.waitFor(() => /Model files: 19\.1\sGiB/.test(barLabel()), { what: 'the memory bar' });
    assert.match(barLabel(), /Model files: 19\.1\sGiB/);
    assert.ok(installedReads(d) >= 1, 'the section reads the list itself');

    // The big model goes idle and unloads on the server: the next reading shows it.
    st.models = st.models.map((m) => (m.name === 'synth-chat-big' ? { ...m, loaded: false } : m));
    invalidateModelReads();
    await d.waitFor(() => /Model files: 3\.2\sGiB/.test(barLabel()), { what: 'the unload to show' });
    assert.match(barLabel(), /Model files: 3\.2\sGiB/, 'the unloaded model no longer counts as a model file in memory');
    assert.match(card(d, 'local').querySelector('[data-model="synth-chat-big"]').textContent, /Not loaded/);

    // Hidden: nothing is asked. Back in view: it reads straight away.
    setVisibility(d, 'hidden');
    await d.settle(60);
    invalidateModelReads();
    const atHide = installedReads(d);
    await d.settle(200);
    assert.equal(installedReads(d), atHide, 'a hidden tab does not read the model list');
    setVisibility(d, 'visible');
    await d.waitFor(() => installedReads(d) > atHide, { what: 'the list to be read again' });
    assert.ok(installedReads(d) > atHide, 'coming back reads it again');

    // Closing the section stops it.
    await d.mount(d.React.createElement('p', null, 'closed'));
    await d.settle(60);
    invalidateModelReads();
    const atClose = installedReads(d);
    await d.settle(250);
    assert.equal(installedReads(d), atClose, 'nothing is read after the section is closed');
  });
});

test('a refusal (403) stops that read for good instead of asking every minute', async () => {
  const st = world({ role: 'member' });
  await withDom(server, { role: 'member', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: false, models: st.models, intervals: { stats: 30, machines: 30, slow: 30 } }));
    await d.waitFor(() => d.requests.some((r) => r.url === '/api/models/inference-budget'), { what: 'the budget to be asked' });
    await d.waitFor(() => d.requests.filter((r) => r.url === '/api/stats').length >= 3, { what: 'a few polls, so a repeat of the budget would have shown' });
    assert.equal(d.requests.filter((r) => r.url === '/api/models/inference-budget').length, 1, 'the budget is asked once and answers "not yours"');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/models/machines')).length, 0);
  });
});

// ---------- Semantics ----------

test('a live region announces the engine state politely, bars and lines are images with text, and everything is in a labelled region', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    await page(d);
    const region = d.q('[data-engine-live]');
    assert.equal(region.getAttribute('role'), 'region');
    assert.ok(region.getAttribute('aria-label'));
    const status = region.querySelector('[role="status"][aria-live="polite"]');
    assert.ok(status && status.className.includes('sr-only'), 'visually hidden polite region');
    assert.equal(status.textContent, '', 'the first reading is not a change: nothing is announced for it');
    for (const img of region.querySelectorAll('[role="img"]')) assert.ok(img.getAttribute('aria-label'), 'every image-role element has a text equivalent');
    assert.ok(region.querySelectorAll('h2, h3').length >= 3, 'headings for the screen-reader outline');
    assert.equal(region.querySelectorAll('a, input, select').length, 0, 'read only: no links or inputs');
    const nonViewButtons = [...region.querySelectorAll('button')].filter((b) => !b.matches('[data-anim-tab], [data-inf-pause], [data-inf-full]'));
    assert.equal(nonViewButtons.length, 0, 'read only: only view controls inside the animation panel');
  });
});

test('a screen reader hears the engine only when it goes up or down, never on an ordinary poll (R4)', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: st.models, intervals: { stats: 25, machines: 600_000, slow: 600_000 } }));
    const region = () => d.q('[data-engine-live] [role="status"][aria-live="polite"].sr-only');
    // Count every change to the region's words or markup.
    let changes = 0;
    const watch = new d.w.MutationObserver((list) => { changes += list.length; });
    watch.observe(region(), { childList: true, characterData: true, subtree: true, attributes: true });
    // Many polls that find the engine running, with the speed changing every time: nothing is said.
    const polls = () => d.requests.filter((r) => r.url === '/api/stats').length;
    const start = polls();
    for (let i = 0; polls() - start < 8; i++) {
      st.stats = { ...STATS, tokensPerSecond: 30 + (i % 10) };
      await d.waitFor(() => polls() > start + i || polls() - start >= 8, { what: 'the next poll' });
    }
    assert.ok(polls() >= 6, 'polled several times');
    assert.match(d.text(), /3\d(\.\d)? tok\/s/, 'the speed on screen did change');
    assert.equal(changes, 0, 'the live region was not touched by ordinary polls');
    assert.equal(region().textContent, '');
    // The engine goes down: one announcement; more polls that find it still down add nothing.
    st.stats = { ...STATS, up: false, tokensPerSecond: null };
    await d.waitFor(() => region().textContent === 'The engine is not running.', { what: 'the down announcement' });
    const afterDown = changes;
    assert.ok(afterDown >= 1);
    const downAt = polls();
    await d.waitFor(() => polls() >= downAt + 4, { what: 'more polls that find it still down' });
    assert.equal(changes, afterDown, 'still down: nothing more is said');
    // And back up.
    st.stats = STATS;
    await d.waitFor(() => region().textContent === 'The engine is running.', { what: 'the up announcement' });
    watch.disconnect();
  });
});

test('Live is translated: the German catalogue carries the section', async () => {
  // The catalogues are loaded lazily through the test server's module runner; a loaded host can drop that call, and the page then stays English for good.
  // Loading them here, before the page asks, takes the runner out of the page's critical path (#3888).
  const fs = require('node:fs'); const path = require('node:path');
  const areas = path.join(__dirname, '..', '..', 'src', 'v2', 'i18n');
  for (const area of fs.readdirSync(areas, { withFileTypes: true })) {
    if (area.isDirectory() && fs.existsSync(path.join(areas, area.name, 'de-DE.ts'))) await server.ssrLoadModule(`/src/v2/i18n/${area.name}/de-DE.ts`);
  }
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: st.handler, language: 'de-DE' }, async (d) => {
    await page(d);
    // The German words arrive as their own chunk, loaded after the page's data: wait for them rather than assume they are there.
    await d.waitFor(() => /Maschinen/.test(d.q('[data-engine-live]')?.textContent ?? ''), { what: 'the German catalogue' });
    const text = d.q('[data-engine-live]').textContent;
    assert.match(text, /Maschinen/);
    assert.match(text, /Antwortgeschwindigkeit/);
    assert.match(text, /Nicht gemessen|Modelldateien/);
    assert.doesNotMatch(text, /Reply speed|Machines/);
    assert.match(text, /20,1\sGiB von 24\sGiB/, 'numbers follow the interface language, as the strip above them does');
  });
});
