'use strict';
// The live engine animation (owner order 2026-12-09): one panel, shown beside the Engine page's live readings and as a side panel where there is room.
// Honesty rules under test: nothing moves unless the server said a model is busy AND the reading is current; unknown and missing readings are drawn as
// outlines and said in words, never as zero or sample data; the Brain tab does not exist until the server answers for it, and its graph starts empty.
// jsdom (v2-dom-harness.cjs): no layout and no real animation; motion is asserted by what the drawing is marked to do. Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const dev = (o) => ({ id: 'x', kind: 'gpu', name: null, memTotalBytes: null, memUsedBytes: null, usesRam: false, powerScope: null, inference: null, readouts: {}, ...o });
const reading = (activity, devices) => ({
  measuredAt: new Date().toISOString(),
  activity,
  machines: [{ id: 'local', name: 'Local engine', kind: 'engine', source: 'local', reason: null, devices: devices || [
    dev({ id: 'cpu', kind: 'cpu', readouts: { util: 31 } }),
    dev({ id: 'ram', kind: 'ram', memTotalBytes: 64 * GIB, memUsedBytes: 16 * GIB }),
    dev({ id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU A', memTotalBytes: 16 * GIB, memUsedBytes: 8 * GIB, inference: true, readouts: { util: 73 } }),
    dev({ id: 'gpu1', kind: 'gpu', name: 'Synthetic GPU B', memTotalBytes: 16 * GIB, memUsedBytes: 4 * GIB, inference: true, readouts: { util: null } }),
  ] }],
});
const busy = [{ model: 'synth-chat-big', machineId: 'local', state: 'busy', tokensPerSecond: 41.2 }];
const idle = [{ model: 'synth-chat-big', machineId: 'local', state: 'idle', tokensPerSecond: null }];
const loading = [{ model: 'synth-chat-big', machineId: 'local', state: 'loading', tokensPerSecond: null }];
const unknown = [{ model: 'synth-chat-big', machineId: 'local', state: 'unknown', tokensPerSecond: null }];

test('the frame follows the server: busy / idle / unknown, speeds, cards, null stays null', async () => {
  const S = await server.ssrLoadModule('/src/v2/data/engine-silicon.ts');
  const b = S.siliconFrame(reading(busy), true);
  assert.equal(b.state, 'busy');
  assert.equal(b.tokensPerSecond, 41.2);
  assert.equal(b.cpuPct, 31);
  assert.equal(b.ramFrac, 0.25);
  assert.deepEqual(b.gpus.map((g) => [g.id, g.utilPct, g.memFrac]), [['gpu0', 73, 0.5], ['gpu1', null, 0.25]], 'an unmeasured card stays null, not 0');
  assert.equal(S.isMoving(b), true);
  assert.equal(S.isMoving(S.siliconFrame(reading(busy), false)), false, 'an old reading never moves');
  assert.equal(S.siliconFrame(reading(idle), true).state, 'idle');
  assert.equal(S.isMoving(S.siliconFrame(reading(idle), true)), false);
  assert.equal(S.siliconFrame(reading(loading), true).state, 'loading');
  assert.equal(S.isMoving(S.siliconFrame(reading(loading), true)), false);
  // Precedence across mixed model states (#3619): busy > loading > unknown > idle.
  const entry = (model, state, tokensPerSecond = null) => ({ model, machineId: 'local', state, tokensPerSecond });
  assert.equal(S.siliconFrame(reading([entry('synth-a', 'busy', 30), entry('synth-b', 'loading')]), true).state, 'busy');
  assert.equal(S.siliconFrame(reading([entry('synth-b', 'loading'), entry('synth-a', 'busy', 30)]), true).state, 'busy');
  assert.equal(S.siliconFrame(reading([entry('synth-a', 'loading'), entry('synth-b', 'unknown')]), true).state, 'loading');
  assert.equal(S.siliconFrame(reading([entry('synth-b', 'unknown'), entry('synth-a', 'loading')]), true).state, 'loading');
  assert.equal(S.siliconFrame(reading([entry('synth-a', 'loading'), entry('synth-b', 'idle')]), true).state, 'loading');
  assert.equal(S.siliconFrame(reading([entry('synth-b', 'idle'), entry('synth-a', 'loading')]), true).state, 'loading');
  assert.equal(S.siliconFrame(reading(unknown), true).state, 'unknown');
  assert.equal(S.siliconFrame(reading(null), true).state, 'unknown', 'no activity list says nothing: unknown, not idle');
  assert.equal(S.siliconFrame(null, true).state, 'none');
  assert.equal(S.siliconFrame({ measuredAt: null, activity: [], machines: [] }, true).state, 'none');
});

test('lit cells: none for null or zero, at least one for any measured work, all at 100', async () => {
  const S = await server.ssrLoadModule('/src/v2/data/engine-silicon.ts');
  assert.equal(S.litCells(null, 16), 0);
  assert.equal(S.litCells(0, 16), 0);
  assert.equal(S.litCells(1, 16), 1);
  assert.equal(S.litCells(50, 16), 8);
  assert.equal(S.litCells(100, 16), 16);
  assert.equal(S.litCells(250, 16), 16);
  assert.ok(S.flowSpeed(null) > 0 && S.flowSpeed(0.1) >= 0.3 && S.flowSpeed(5000) <= 1.6);
});

test('brain events: parsed with checks, history does not light, the chat page sits first, edges run from the chat page', async () => {
  const B = await server.ssrLoadModule('/src/v2/data/brain-activity.ts');
  assert.equal(B.parseActivity({ enabled: 'yes', events: [] }), null);
  assert.equal(B.parseActivity(null), null);
  const a = B.parseActivity({ enabled: true, next: 9, events: [
    { seq: 1, kind: 'read', relation: 'link', page: 'Garden', from: 'Chat one', atMs: 1 },
    { seq: 2, kind: 'read', relation: 'current', page: 'Chat one', from: null, atMs: 2 },
    { seq: 3, kind: 'smell', relation: 'link', page: 'Bad', from: null, atMs: 3 },
    { seq: 4, kind: 'write', relation: 'journal', page: '2026-12-09', from: 'Chat one', atMs: 4 },
    { seq: 5, kind: 'read', relation: 'nope', page: 'Bad2', from: null, atMs: 5 },
  ] });
  assert.equal(a.events.length, 3);
  assert.equal(a.next, 9);
  const hist = B.applyEvents(B.EMPTY_GRAPH, a.events, false, 1000);
  assert.deepEqual(hist.nodes.map((n) => n.name), ['Chat one', 'Garden', '2026-12-09']);
  assert.ok(hist.nodes.every((n) => n.litAt === 0), 'history is not lit');
  assert.deepEqual(hist.edges, [{ from: 'Chat one', to: 'Garden' }, { from: 'Chat one', to: '2026-12-09' }]);
  assert.equal(hist.nodes.find((n) => n.name === '2026-12-09').kind, 'write');
  const next = B.applyEvents(hist, [{ seq: 10, kind: 'read', relation: 'link', page: 'Garden', from: 'Chat one', atMs: 9 }], true, 5000);
  assert.equal(next.nodes.find((n) => n.name === 'Garden').litAt, 5000, 'a new event lights its page');
  assert.equal(next.edges.length, 2, 'the same edge is not drawn twice');
  const many = B.applyEvents(B.EMPTY_GRAPH, Array.from({ length: 60 }, (_, i) => ({ seq: i, kind: 'read', relation: 'link', page: `P${i}`, from: null, atMs: i })), true, 1);
  assert.equal(many.nodes.length, B.MAX_NODES);
});

async function mount(d, props) {
  const { EngineAnimation } = await d.ssr('/src/v2/surfaces/EngineAnimation.tsx');
  await d.mount(d.React.createElement(EngineAnimation, props));
  await d.settle(80);
}
const run = (handler, body, opts = {}) => withDom(server, { role: 'admin', handler: handler || (() => undefined), ...opts }, body);
const svg = (d) => d.q('[data-silicon]');

test('busy and current: the drawing is marked moving, and the words carry every figure', async () => {
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(busy), live: true });
    assert.equal(svg(d).getAttribute('data-silicon'), 'busy');
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'moving');
    assert.equal(svg(d).getAttribute('aria-hidden'), 'true', 'decoration: the words say it');
    assert.equal(d.qa('[data-gpu]').length, 2);
    const words = d.q('[data-engine-animation]').textContent;
    assert.match(words, /Busy/);
    assert.match(words, /41\.2/);
    assert.match(words, /73% busy/);
    assert.match(words, /Synthetic GPU A/);
    assert.match(words, /Not measured/, 'the card that sent no figure says so');
    assert.doesNotMatch(words, /\b0% busy/, 'never a made-up zero');
  });
});

test('idle, unknown and an old reading are still; unknown is drawn as outlines and says "Not measured"', async () => {
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(idle), live: true });
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still');
    assert.match(d.q('[data-anim-state]').textContent, /Idle/);
  });
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(loading), live: true });
    assert.equal(svg(d).getAttribute('data-silicon'), 'loading');
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still');
    assert.equal(d.q('[data-silicon] rect[stroke-dasharray]'), null, 'loading outlines are solid, not dashed');
    assert.match(d.q('[data-anim-state]').textContent, /Loading/);
  });
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(unknown), live: true });
    assert.equal(svg(d).getAttribute('data-silicon'), 'unknown');
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still');
    assert.match(d.q('[data-anim-state]').textContent, /Not measured/);
    assert.ok(d.q('[data-silicon] [stroke-dasharray]'), 'outlines are dashed');
  });
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(busy), live: false });
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still', 'busy but old: still');
    assert.ok(d.q('[data-anim-old]'), 'and it says the reading is old');
  });
});

test('reduced motion: a busy engine is one still frame', async () => {
  await run(null, async (d) => {
    d.w.document.documentElement.dataset.motion = 'reduce';
    await mount(d, { available: true, reading: reading(busy), live: true });
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still');
  });
});

test('nothing to draw: not available, not read yet, or no engine machine each say so and draw nothing', async () => {
  await run(null, async (d) => {
    await mount(d, { available: false, reading: null, live: false });
    assert.ok(d.q('[data-anim-note="unavailable"]'));
    assert.equal(svg(d), null);
  });
  await run(null, async (d) => {
    await mount(d, { available: null, reading: null, live: false });
    assert.ok(d.q('[data-anim-note="reading"]'));
    assert.equal(svg(d), null);
  });
  await run(null, async (d) => {
    await mount(d, { available: true, reading: { measuredAt: null, activity: [], machines: [] }, live: true });
    assert.ok(d.q('[data-anim-note="none"]'));
    assert.equal(svg(d), null);
  });
});

test('Brain tab: absent until the server has it switched on; then an empty graph, then the pages from the events, names only', async () => {
  const status = (enabled) => ({ ok: true, enabled });
  let on = false;
  const events = [
    { seq: 1, kind: 'read', relation: 'current', page: 'Chat one', from: null, atMs: 1 },
    { seq: 2, kind: 'read', relation: 'link', page: 'Garden notes', from: 'Chat one', atMs: 2 },
  ];
  const handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/brain/status') return on ? { enabled: true, folder: 'Noevia Brain', exists: true, pages: 3, journals: 1, lastWriteMs: null, truncated: false } : json({ error: 'not_found' }, 404);
    if (p === '/api/brain/activity') return { enabled: true, events: rel.includes('since=0') ? events : [], next: 5 };
    return undefined;
  };
  void status;
  await run(handler, async (d) => {
    await mount(d, { available: true, reading: reading(idle), live: true });
    assert.equal(d.q('[data-anim-tab="brain"]'), null, 'the server answered 404: no Brain tab');
  });
  on = true;
  await run(handler, async (d) => {
    await mount(d, { available: true, reading: reading(idle), live: true });
    await d.waitFor(() => d.q('[data-anim-tab="brain"]'), { what: 'the Brain tab' });
    assert.ok(d.q('[data-anim-tab="engine"]'));
    await d.click(d.q('[data-anim-tab="brain"]'));
    await d.waitFor(() => d.qa('[data-brain-page]').length === 2, { what: 'two pages' });
    assert.deepEqual(d.qa('[data-brain-page]').map((g) => g.getAttribute('data-brain-page')), ['Chat one', 'Garden notes']);
    assert.equal(d.qa('[data-brain-graph] line').length, 1, 'one edge from the chat page');
    assert.ok(d.requests.every((r) => !/\bbody\b|text/.test(r.url)), 'only page names are asked for');
    await d.click(d.q('[data-anim-tab="engine"]'));
    assert.ok(d.q('[data-silicon]'));
  });
});

test('Brain tab: switched off on the server (enabled false) means no tab', async () => {
  const handler = (rel) => (rel.split('?')[0] === '/api/brain/status' ? { enabled: false, folder: 'Noevia Brain', exists: false, pages: 0, journals: 0, lastWriteMs: null, truncated: false } : undefined);
  await run(handler, async (d) => {
    await mount(d, { available: true, reading: reading(idle), live: true });
    await d.settle(150);
    assert.equal(d.q('[data-anim-tab="brain"]'), null);
  });
});

test('the side panel stream asks once for everyone, stops on a 404 and never asks when not enabled', async () => {
  let reads = 0;
  const handler = (rel) => { if (rel.split('?')[0] === '/api/engine/devices') { reads++; return json({ error: 'not_found' }, 404); } return undefined; };
  await run(handler, async (d) => {
    const M = await d.ssr('/src/v2/data/engine-devices-stream.ts');
    M.resetDevicesStream();
    function A() { const s = M.useDevicesStream(true); return d.React.createElement('i', { id: 'a' }, String(s.available)); }
    function B() { const s = M.useDevicesStream(true); return d.React.createElement('i', { id: 'b' }, String(s.available)); }
    function Off() { const s = M.useDevicesStream(false); return d.React.createElement('i', { id: 'c' }, String(s.available)); }
    await d.mount(d.React.createElement('div', null, d.React.createElement(A), d.React.createElement(B), d.React.createElement(Off)));
    await d.waitFor(() => d.q('#a').textContent === 'false', { what: 'the 404' });
    assert.equal(d.q('#b').textContent, 'false');
    assert.equal(d.q('#c').textContent, 'null', 'a screen that is not enabled sees nothing');
    assert.equal(reads, 1, 'one request for both readers');
    await d.settle(2300);
    assert.equal(reads, 1, 'a 404 is not asked again');
    M.resetDevicesStream();
  });
});

test('the shared stream does not start a new request when a reader re-renders (a changing subscribe function would)', async () => {
  let reads = 0;
  const handler = (rel) => { if (rel.split('?')[0] === '/api/engine/devices') { reads++; return { measuredAt: new Date().toISOString(), activity: [], machines: [] }; } return undefined; };
  await run(handler, async (d) => {
    const M = await d.ssr('/src/v2/data/engine-devices-stream.ts');
    M.resetDevicesStream();
    function A() { const s = M.useDevicesStream(true); const [n, set] = d.React.useState(0); d.React.useEffect(() => { if (n < 12) set(n + 1); }, [n, s]); return d.React.createElement('i', { id: 'a' }, String(s.available)); }
    await d.mount(d.React.createElement(A));
    await d.waitFor(() => d.q('#a').textContent === 'true', { what: 'the first reading' });
    await d.settle(600);
    assert.equal(reads, 1, 'many re-renders, one request');
    M.resetDevicesStream();
  });
});

test('Facts tab, pause toggle, and full-screen dialog work on live readings', async () => {
  await run(null, async (d) => {
    await mount(d, { available: true, reading: reading(busy), live: true });
    assert.ok(d.q('[data-anim-tab="engine"]'));
    assert.ok(d.q('[data-anim-tab="facts"]'));
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'moving');

    // Pause stops motion; resume restores it.
    await d.click(d.q('[data-inf-pause]'));
    assert.equal(d.q('[data-inf-pause]').getAttribute('aria-pressed'), 'true');
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'still');
    assert.ok(d.q('[data-anim-paused]'));
    await d.click(d.q('[data-inf-pause]'));
    assert.equal(d.q('[data-inf-pause]').getAttribute('aria-pressed'), 'false');
    assert.equal(svg(d).getAttribute('data-silicon-motion'), 'moving');

    // Facts tab hides canvas and shows facts breakdown.
    await d.click(d.q('[data-anim-tab="facts"]'));
    assert.equal(svg(d), null);
    assert.ok(d.q('[data-anim-facts-tab]'));
    assert.match(d.q('[data-anim-facts-tab]').textContent, /41\.2/);
    assert.equal(d.q('[data-inf-pause]'), null);
    await d.click(d.q('[data-anim-tab="engine"]'));
    assert.ok(svg(d));

    // Full-screen dialog opens with the live view.
    await d.click(d.q('[data-inf-full]'));
    await d.waitFor(() => d.q('[data-inf-dialog]'), { what: 'full-screen inference dialog' });
    assert.ok(d.q('[data-inf-dialog] [data-silicon]'));
  });
});
