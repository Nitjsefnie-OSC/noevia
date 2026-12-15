'use strict';
// Engine > Live polling pace (R6 and R7 of the review of #197): a slow poll is never retried sooner than its own pace, a failing fast poll backs off, the
// read functions are taken once (no stale closure), and the "Waiting now" tile says in a plain sentence why it has no number.
// jsdom through Vite SSR (v2-dom-harness.cjs); timers are counted by wrapping the window's own setTimeout (v2-timer-watch.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { watchTimers } = require('./v2-timer-watch.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('retry timing: never sooner than the poll, steps of 4 s up to 30 s, and a one-shot read gives up after five', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const { retryDelay, RETRY_CAP_MS, ONE_SHOT_RETRIES } = await d.ssr('/src/v2/data/poll.ts');
    assert.equal(RETRY_CAP_MS, 30_000);
    assert.equal(ONE_SHOT_RETRIES, 5);
    // A fast poll backs off: 4 s, 8 s, 12 s … and stops growing at the cap.
    assert.deepEqual([1, 2, 3, 8, 9, 50].map((n) => retryDelay(2000, n, true)), [4000, 8000, 12_000, 30_000, 30_000, 30_000]);
    // A slow poll keeps its own pace: the 60 s poll is not retried after 30 s (R6).
    for (const n of [1, 2, 8, 20]) assert.equal(retryDelay(60_000, n, true), 60_000, `60 s poll, failure ${n}`);
    assert.equal(retryDelay(15_000, 1, true), 15_000, 'a 15 s poll is not retried after 4 s');
    assert.equal(retryDelay(15_000, 5, true), 20_000);
    // Never sooner than the previous retry, whatever the numbers.
    for (const poll of [1000, 2000, 15_000, 60_000]) {
      let prev = 0;
      for (let n = 1; n <= 40; n++) { const wait = retryDelay(poll, n, true); assert.ok(wait >= prev && wait >= poll, `${poll} ms poll, failure ${n}`); prev = wait; }
    }
    // A one-shot read (no regular polling) retries soon, as it always did.
    assert.deepEqual([1, 2, 3].map((n) => retryDelay(60_000, n, false)), [4000, 8000, 12_000]);
  });
});

test('a failing read on a 60 s poll is not asked again before the next 60 s (R6); a fast poll backs off', async () => {
  await withDom(server, { role: 'admin', handler: () => json({ error: 'boom' }, 500) }, async (d) => {
    const { usePolled } = await d.ssr('/src/v2/data/poll.ts');
    const h = d.React.createElement;
    const timers = watchTimers(d.w);
    const calls = { slow: 0, fast: 0 };
    function Probe() {
      usePolled(() => { calls.slow += 1; return Promise.reject(new Error('HTTP 500')); }, 60_000, () => true, { keepRetrying: true });
      usePolled(() => { calls.fast += 1; return Promise.reject(new Error('HTTP 500')); }, 25, () => true, { keepRetrying: true });
      return h('p', null, 'probe');
    }
    await d.mount(h(Probe));
    // Both failures have been seen and each has scheduled its next try: wait for that, not for a set time (#3896).
    await d.waitFor(() => timers.delays.includes(60_000) && timers.delays.includes(4000), { what: 'both polls to schedule their retries' });
    assert.equal(calls.slow, 1, 'one try, then it waits');
    assert.equal(calls.fast, 1, 'a failing fast poll waits 4 s before its next try, not 25 ms');
    assert.ok(timers.delays.includes(60_000), 'the slow poll waits a whole poll');
    assert.ok(!timers.delays.some((ms) => ms > 25 && ms < 4000), 'no retry sooner than the first back-off step');
    assert.ok(timers.delays.includes(4000), 'the fast poll backs off to 4 s');
    assert.ok(!timers.delays.includes(30_000), 'and the slow one is never retried at 30 s');
    await d.mount(h('p', null, 'gone'));
  });
});

test('the read function is taken from the latest render without restarting the poll (R6: no stale closure, no extra request)', async () => {
  const seen = [];
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const { usePolled } = await d.ssr('/src/v2/data/poll.ts');
    const h = d.React.createElement;
    function Probe({ word }) {
      const { data } = usePolled(() => { seen.push(word); return Promise.resolve(word); }, 30, () => true);
      return h('p', { id: 'out' }, data ?? 'none');
    }
    await d.mount(h(Probe, { word: 'first' }));
    await d.waitFor(() => d.q('#out')?.textContent === 'first', { what: 'the first reading' });
    assert.equal(d.q('#out').textContent, 'first');
    const before = seen.length;
    await d.mount(h(Probe, { word: 'second' }));
    await d.waitFor(() => d.q('#out')?.textContent === 'second', { what: 'the next look to use the new closure' });
    assert.equal(d.q('#out').textContent, 'second', 'a changed closure is used by the next look');
    assert.ok(seen.length - before <= 8, 'the poll was not restarted into a burst of reads');
    await d.mount(h('p', null, 'gone'));
  });
});

test('the "Waiting now" tile says in a plain sentence that the server does not report it yet (R7)', async () => {
  // The German words are loaded lazily through the test server, which can drop that call under load and leave the page in English: load them first (#3896).
  const fs = require('node:fs'); const path = require('node:path');
  const areas = path.join(__dirname, '..', '..', 'src', 'v2', 'i18n');
  for (const area of fs.readdirSync(areas, { withFileTypes: true })) {
    if (area.isDirectory() && fs.existsSync(path.join(areas, area.name, 'de-DE.ts'))) await server.ssrLoadModule(`/src/v2/i18n/${area.name}/de-DE.ts`);
  }
  for (const [language, tip] of [['en-GB', 'The server does not report this yet.'], ['de-DE', 'Der Server meldet das noch nicht.']]) {
    await withDom(server, { role: 'admin', language, handler: (rel) => {
      const p = rel.split('?')[0];
      if (p === '/api/stats') return { up: true, tokensPerSecond: 10, timeToFirstToken: 0.3, requestCount: 1, vramGb: 5 };
      if (p === '/api/models/machines') return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }], services: [], health: { services: {}, machines: { local: 'up' } } };
      return undefined;
    } }, async (d) => {
      const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
      clearRequestCache();
      const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
      await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models: [], intervals: { stats: 600_000, machines: 600_000, slow: 600_000 } }));
      const find = () => [...(d.qa('[data-engine-live] dl > div')[2]?.querySelectorAll('[title]') ?? [])].find((n) => n.getAttribute('title') === tip);
      await d.waitFor(find, { what: `the waiting note in ${language}` });
      const note = find();
      assert.ok(note, `${language}: the waiting figure carries "${tip}"`);
      assert.doesNotMatch(note.getAttribute('title'), /Not measured|Nicht gemessen|on this machine|dieser Maschine/);
    });
  }
});
