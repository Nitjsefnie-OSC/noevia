'use strict';
// Engine > Live resilience (R8 of the review of #197): a route answering 500 must not cause a request storm (bounded tries, then a back-off), a 403 is
// final, and closing the section leaves no timer, listener or late update behind.
// jsdom through Vite SSR (v2-dom-harness.cjs); timers are counted by wrapping the window's own setTimeout (v2-timer-watch.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { watchTimers, watchListeners } = require('./v2-timer-watch.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('closing the section leaves no timer and no listener, and an answer that arrives afterwards is ignored (R8)', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const { usePolled } = await d.ssr('/src/v2/data/poll.ts');
    const h = d.React.createElement;
    const timers = watchTimers(d.w);
    const listeners = watchListeners(d.w.document);
    let release;
    const slow = new Promise((resolve) => { release = resolve; });
    let reads = 0;
    function Probe() {
      usePolled(() => { reads += 1; return reads === 1 ? Promise.resolve('ok') : slow; }, 20, () => true);
      return h('p', null, 'probe');
    }
    await d.mount(h(Probe));
    await d.waitFor(() => reads >= 2 && listeners.size >= 1, { what: 'the probe polled twice and listens for the tab coming back' });
    assert.ok(reads >= 2, 'it polled, and the second read is still waiting for its answer');
    assert.ok(listeners.size >= 1, 'it listens for the tab coming back');
    const errors = [];
    const spy = console.error;
    console.error = (...a) => { errors.push(a.join(' ')); };
    try {
      await d.mount(h('p', null, 'closed'));
      await d.waitFor(() => listeners.size === 0 && timers.pending.size === 0, { what: 'the probe cleaned up' });
      assert.equal(listeners.size, 0, 'no visibilitychange listener left');
      assert.equal(timers.pending.size, 0, 'no timer left');
      const atClose = reads;
      release('late');
      await d.settle(120);
      assert.equal(reads, atClose, 'the late answer starts no new read');
      assert.equal(timers.pending.size, 0, 'and schedules no timer');
      assert.deepEqual(errors, [], 'and updates nothing (no warning)');
    } finally { console.error = spy; }
  });
});

test('a route answering 500 is not hammered: bounded tries and a back-off, then the screen still works (R8)', async () => {
  const routes = ['/api/stats', '/api/models/machines', '/api/models/installed', '/api/auto-roles', '/api/models/assignments', '/api/models/inference-budget'];
  await withDom(server, { role: 'admin', handler: (rel) => (routes.includes(rel.split('?')[0]) ? json({ error: 'boom' }, 500) : undefined) }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    const timers = watchTimers(d.w);
    // Intervals far shorter than any real one: a loop with no back-off would make hundreds of requests in this time.
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: [], intervals: { stats: 10, machines: 10, slow: 10 } }));
    const count = (route) => d.requests.filter((r) => r.url.split('?')[0] === route).length;
    await d.waitFor(() => routes.every((route) => count(route) >= 1) && d.q('[data-engine-live] [role="alert"]'), { what: 'every route was tried once and the failure is shown' });
    await d.settle(400); // a short window in which a loop with no back-off would fire again; waiting longer only makes the check weaker on a quiet host, never failing on a busy one
    for (const route of routes) {
      const n = d.requests.filter((r) => r.url.split('?')[0] === route).length;
      assert.ok(n >= 1 && n <= 2, `${route}: ${n} requests in 1.2 s of a 500 (one try, then a 4 s back-off)`);
    }
    assert.ok(d.requests.length <= routes.length * 2, `${d.requests.length} requests in all`);
    assert.ok(!timers.delays.some((ms) => ms >= 10 && ms < 4000), 'every retry waits at least the first back-off step');
    assert.ok(d.q('[data-engine-live]'), 'the section is still there, saying what failed');
    assert.ok(d.q('[data-engine-live] [role="alert"]'));
    await d.mount(d.React.createElement('p', null, 'gone'));
    await d.waitFor(() => timers.pending.size === 0, { what: 'closing it clears every timer' });
    assert.equal(timers.pending.size, 0, 'closing it clears every timer');
  });
});

test('a 403 is final and a 500 is not: the refused read stops, the failing one keeps its back-off (R8)', async () => {
  await withDom(server, { role: 'member', handler: (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/inference-budget') return json({ error: 'Administrator access is required.' }, 403);
    if (p === '/api/stats') return json({ error: 'boom' }, 500);
    return undefined;
  } }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    const timers = watchTimers(d.w);
    await d.mount(d.React.createElement(EngineLive, { isAdmin: false, models: [], intervals: { stats: 10, machines: 10, slow: 10 } }));
    await d.waitFor(() => d.requests.some((r) => r.url === '/api/models/inference-budget') && d.requests.some((r) => r.url === '/api/stats'), { what: 'the refused and the failing read were both tried' });
    await d.settle(400);
    assert.equal(d.requests.filter((r) => r.url === '/api/models/inference-budget').length, 1, 'refused once, never again');
    assert.equal(d.requests.filter((r) => r.url === '/api/models/machines' || r.url.startsWith('/api/models/machines?')).length, 0, 'a member never asks for the machines');
    assert.ok(d.requests.filter((r) => r.url === '/api/stats').length <= 2, 'the failing stats read backs off');
    await d.mount(d.React.createElement('p', null, 'gone'));
    await d.waitFor(() => timers.pending.size === 0, { what: 'closing it clears every timer' });
    assert.equal(timers.pending.size, 0);
  });
});

