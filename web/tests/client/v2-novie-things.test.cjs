'use strict';
// Live things on Novie's page (data/novie-things.ts + surfaces/NovieThings.tsx): tick list, open list in rail/menu,
// one step back, two at once, closed thing, bad_thing, older door, 2 s poll only while open and visible, and Security S1
// (every string renders strictly as plain text, never Markdown/autolink/HTML). Made-up servers; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const nowIso = () => new Date().toISOString();
const jsonRes = (body, status = 200) => new Response(JSON.stringify(body), {
  status,
  headers: { 'content-type': 'application/json', 'cache-control': 'no-store' },
});

function makeSnap(over = {}) {
  return {
    thing: 'h_q7m2x9k4ta',
    rev: 1,
    look: { title: 'Garden shed', parts: [{ kind: 'list', name: 'items' }] },
    values: {
      items: [
        { text: 'Measure the floor', done: true },
        { text: 'Screws, 5 x 60 mm', done: false },
        { text: 'Four posts', done: false },
      ],
    },
    by: 'her',
    at: nowIso(),
    back: false,
    last: { added: ['Measure the floor', 'Screws, 5 x 60 mm', 'Four posts'], removed: [], ticked: [], unticked: [] },
    ...over,
  };
}

/** Deterministic manual clock/timers for NovieThingsStore tests. */
function fakeClock() {
  let seq = 0, vis = true;
  const timers = new Map();
  return {
    visible: () => vis,
    setVisible: (v) => { vis = v; },
    later: (fn, ms) => {
      const id = ++seq;
      timers.set(id, { fn, ms });
      return () => { timers.delete(id); };
    },
    count: () => timers.size,
    fireAll: () => {
      const list = [...timers.entries()];
      timers.clear();
      for (const [, t] of list) t.fn();
    },
    fireDebounce: () => {
      const list = [...timers.entries()].filter(([, t]) => t.ms < 1000);
      for (const [id] of list) timers.delete(id);
      for (const [, t] of list) t.fn();
    },
    now: () => Date.now(),
  };
}

test('store: debounced tick, immediate add, one step back <-> step forward again, and 2 s poll only while open & visible', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    let cur = makeSnap();
    const versions = [cur];
    const calls = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 2000,
      fetch: async (url, init) => {
        calls.push(`${init?.method ?? 'GET'} ${url}`);
        if (url === '/api/novie-tab/thing?thing=h_q7m2x9k4ta') return jsonRes(cur);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          if (b.back === true) {
            const prev = versions[versions.length - 2];
            cur = { ...prev, rev: cur.rev + 1, by: 'him', at: nowIso(), back: true, last: { added: [], removed: ['Wood glue'], ticked: [], unticked: [] } };
            versions.push(cur);
            return jsonRes(cur);
          }
          cur = {
            ...cur,
            rev: cur.rev + 1,
            values: { ...cur.values, ...b.set },
            by: 'him',
            at: nowIso(),
            back: true,
            last: { added: b.set.items.length > cur.values.items.length ? [b.set.items.at(-1).text] : [], removed: [], ticked: ['Screws, 5 x 60 mm'], unticked: [] },
          };
          versions.push(cur);
          return jsonRes(cur);
        }
        return jsonRes({ code: 'not_found' }, 404);
      },
    });

    // No timer before opening.
    assert.equal(clock.count(), 0);
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 1);
    assert.equal(clock.count(), 1, '2 s poll scheduled while open and visible');

    // Hidden tab stops polling immediately.
    clock.setVisible(false);
    store.onVisibilityChange();
    assert.equal(clock.count(), 0, 'poll cancelled when hidden');
    clock.setVisible(true);
    store.onVisibilityChange();
    await d.settle(20);
    assert.equal(clock.count(), 1, 'poll resumed when visible');

    // Toggle waits for debounce pause before posting.
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    assert.equal(calls.filter((c) => c.startsWith('POST')).length, 0, 'debounced before pause');
    assert.equal(store.valuesFor('h_q7m2x9k4ta').items[1].done, true, 'optimistic tick');

    // Add flushes right away (merging the pending toggle in one POST).
    assert.equal(store.addItem('h_q7m2x9k4ta', 'items', 'Wood glue'), true);
    await d.settle(20);
    assert.equal(calls.filter((c) => c.startsWith('POST')).length, 1);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    assert.equal(store.snapshot().ownBackRev.h_q7m2x9k4ta, undefined);

    // One step back sets ownBackRev to the new rev (3) so UI shows "Step forward again".
    await store.stepBack('h_q7m2x9k4ta');
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 3);
    assert.equal(store.snapshot().ownBackRev.h_q7m2x9k4ta, 3);

    // Pressing again steps forward to rev 4 and clears ownBackRev so UI returns to "One step back".
    await store.stepBack('h_q7m2x9k4ta');
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 4);
    assert.equal(store.snapshot().ownBackRev.h_q7m2x9k4ta, undefined);

    // Closing stops polling immediately.
    store.closeThing();
    assert.equal(clock.count(), 0, 'poll cancelled on close');
    store.dispose();
  });
});

test('store: 409 changed conflict shows hers, keeps his unsaved op, and repeatConflict re-applies cleanly', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const hers = makeSnap({
      rev: 2,
      values: {
        items: [
          { text: 'Measure the floor', done: true },
          { text: 'Screws, 5 x 60 mm', done: false },
          { text: 'Four posts', done: false },
          { text: 'Roof felt, 5 m', done: false },
        ],
      },
      last: { added: ['Roof felt, 5 m'], removed: [], ticked: [], unticked: [] },
    });
    let postCount = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(makeSnap());
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          postCount += 1;
          const b = JSON.parse(init.body);
          if (postCount === 1) {
            assert.equal(b.base, 1);
            return jsonRes({ changed: true, ...hers }, 409);
          }
          assert.equal(b.base, 2, 'repeat uses newest rev as base');
          assert.equal(b.set.items[1].done, true, 'his tick re-applied on top of hers');
          assert.equal(b.set.items[3].text, 'Roof felt, 5 m', 'her added item kept');
          return jsonRes({ ...hers, rev: 3, by: 'him', back: true, values: b.set, last: { added: [], removed: [], ticked: ['Screws, 5 x 60 mm'], unticked: [] } });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    clock.fireAll();
    await d.settle(20);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta.ops[0].kind, 'tick');
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta.ops[0].text, 'Screws, 5 x 60 mm');

    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 3);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined);
    store.dispose();
  });
});

test('store: bad_thing reloads thing; not_found closes and sets closedNotice; older door fetches nothing', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    let getCount = 0;
    let mode = 'bad_thing';
    const store = new NovieThingsStore({
      ...clock,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) { getCount += 1; return jsonRes(makeSnap()); }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          if (mode === 'bad_thing') return jsonRes({ event: 'error', code: 'bad_thing' }, 422);
          return jsonRes({ event: 'error', code: 'not_found' }, 409);
        }
        return jsonRes({ things: [] });
      },
    });
    // Older door: status.things is undefined -> zero requests made.
    store.syncStatus(undefined);
    await d.settle(10);
    assert.equal(getCount, 0);

    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(getCount, 1);

    // bad_thing sets notice and asks `thing` again.
    store.addItem('h_q7m2x9k4ta', 'items', 'Extra');
    await d.settle(20);
    assert.equal(store.snapshot().notices.h_q7m2x9k4ta, 'bad_thing');
    assert.equal(getCount, 2, 'bad_thing refetches thing');

    // not_found closes the open thing and records closedNotice.
    mode = 'not_found';
    store.addItem('h_q7m2x9k4ta', 'items', 'After close');
    await d.settle(20);
    assert.equal(store.snapshot().openId, null);
    assert.deepEqual(store.snapshot().closedNotice, { title: 'Garden shed' });
    store.dispose();
  });
});

test('UI: plain text only (Security S1), unknown part skipped, only last items get who/when, no remove/edit buttons, rail shows open lists', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingCards, NovieThingHost } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    const hostile = '<script>window.__bad=1</script> https://elsewhere.invalid [click](https://elsewhere.invalid) <img src=x onerror="window.__bad=1">';
    const snap = makeSnap({
      rev: 2,
      back: true,
      look: {
        title: hostile.slice(0, 120),
        parts: [
          { kind: 'list', name: 'items', label: hostile.slice(0, 120) },
          { kind: 'future_widget', name: 'w' },
        ],
      },
      values: {
        items: [
          { text: 'Old item untouched', done: true },
          { text: hostile, done: false },
        ],
      },
      by: 'her',
      last: { added: [hostile], removed: [], ticked: [], unticked: [] },
    });
    const clock = fakeClock();
    const store = new NovieThingsStore({
      ...clock,
      fetch: async () => jsonRes(snap),
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);

    const E = d.React.createElement;
    await d.mount(E('div', null,
      E(NovieThingCards, { things: [{ thing: 'h_q7m2x9k4ta', title: snap.look.title }], store, side: true }),
      E(NovieThingHost, { store, side: true }),
    ));
    await d.settle(30);

    const pane = d.q('[data-novie-thing-pane="side"]');
    assert.ok(pane, 'renders side pane on wide layout');

    // Security S1: zero links, images, or scripts rendered anywhere in cards or pane!
    assert.equal(d.qa('[data-novie-thing-pane] a, [data-novie-things] a').length, 0, 'no autolink or markdown links');
    assert.equal(d.qa('[data-novie-thing-pane] img, [data-novie-things] img').length, 0, 'no injected images');
    assert.equal(d.qa('[data-novie-thing-pane] script, [data-novie-things] script').length, 0, 'no injected scripts');
    assert.equal(d.w.__bad, undefined, 'no script ran');
    assert.ok(pane.textContent.includes('<script>window.__bad=1</script>'), 'script tag shown literally as plain text');
    assert.ok(pane.textContent.includes('https://elsewhere.invalid'), 'URL shown literally as plain text');

    // Unknown part skipped cleanly with the exact one-line notice.
    const unknown = d.q('[data-novie-thing-unknown]');
    assert.ok(unknown && /can’t be shown here yet/i.test(unknown.textContent), 'unknown part skipped with one line');

    // Only the item in `last.added` gets a who/when subtitle; older item gets NONE.
    const items = d.qa('[data-novie-thing-item]');
    assert.equal(items.length, 2);
    assert.equal(items[0].querySelector('[data-novie-thing-item-meta]'), null, 'older item shows no guessed who/when');
    const freshMeta = items[1].querySelector('[data-novie-thing-item-meta]');
    assert.ok(freshMeta && /Added by Novie/i.test(freshMeta.textContent), 'item in last.added shows Added by Novie');
    assert.equal(items[1].dataset.fresh, 'her');

    // No remove or rewrite buttons exist.
    assert.equal(d.qa('[data-novie-thing-pane] button').filter((b) => /delete|remove|edit/i.test(b.textContent)).length, 0);
    // "One step back" button shown when back === true, and truthful next-message note present.
    assert.ok(d.q('[data-novie-thing-back="back"]'));
    assert.match(d.q('[data-novie-thing-note]').textContent, /next message/i);

    store.dispose();
  });
});

// ── REVIEW-1 nine concurrency / edge cases (red-first) ──────────────────────────────────────

test('case 1: newer rev arriving during 250ms debounce must NOT bump queued base (hers never overwritten)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    const v2Her = makeSnap({
      rev: 2,
      values: {
        items: [
          { text: 'Measure the floor', done: true },
          { text: 'Screws, 5 x 60 mm', done: false },
          { text: 'Four posts', done: true },
        ],
      },
      by: 'her',
      last: { added: [], removed: [], ticked: ['Four posts'], unticked: [] },
    });
    let resolveLateGet;
    let getCall = 0;
    const postedBases = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) {
          getCall += 1;
          if (getCall === 1) return jsonRes(v1);
          return new Promise((r) => { resolveLateGet = () => r(jsonRes(v2Her)); });
        }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          postedBases.push(b.base);
          if (b.base !== 2) return jsonRes({ changed: true, ...v2Her }, 409);
          return jsonRes({ ...v2Her, rev: 3, by: 'him', values: b.set, back: true });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    // Start a background fetch that will deliver rev 2 while his tick is in the 250ms debounce window.
    const lateFetch = store.fetchOne('h_q7m2x9k4ta');
    store.toggle('h_q7m2x9k4ta', 'items', 1); // built from rev 1
    resolveLateGet();
    await lateFetch;
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    // Now debounce fires: MUST send base 1 (not 2!), so door returns 409 changed instead of overwriting hers.
    clock.fireAll();
    await d.settle(30);
    assert.deepEqual(postedBases, [1], 'flush must send the base rev the queued values were built from');
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta?.kind, 'changed');
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.values.items[2].done, true, 'her tick preserved');
    store.dispose();
  });
});

test('case 2: edit queued during in-flight set joins conflict on 409 changed (never flushed against newest rev) and only proceeds on exact match', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    const v2Her = makeSnap({
      rev: 2,
      values: {
        items: [
          { text: 'Measure the floor', done: true },
          { text: 'Screws, 5 x 60 mm', done: false },
          { text: 'Four posts', done: false },
          { text: 'Roof felt', done: false },
        ],
      },
      by: 'her',
      last: { added: ['Roof felt'], removed: [], ticked: [], unticked: [] },
    });
    let resolvePost1;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (posts.length === 1) return new Promise((r) => { resolvePost1 = () => r(jsonRes({ changed: true, ...v2Her }, 409)); });
          return jsonRes({ ...v2Her, rev: 3, by: 'him', values: b.set, back: true });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1); // tick Screws
    clock.fireAll(); // starts POST #1 (in flight)
    await d.settle(10);
    assert.equal(posts.length, 1);
    // While POST #1 is in flight, he ticks Four posts too.
    store.toggle('h_q7m2x9k4ta', 'items', 2);
    // POST #1 returns 409 changed with her rev 2!
    resolvePost1();
    await d.settle(30);
    // MUST NOT send a second POST overwriting her rev 2; both ops must be in conflict in order.
    assert.equal(posts.length, 1, 'second queued edit must not be flushed after changed');
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'conflict exists');
    assert.deepEqual(c.ops.map((o) => o.text), ['Screws, 5 x 60 mm', 'Four posts']);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.values.items.length, 4, 'her added item kept');
    store.dispose();
  });

  // Second half of case 2: if a 200 OK answer does NOT match what was sent, queued edit joins conflict instead of overwriting.
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    const diverged = makeSnap({
      rev: 2,
      values: {
        items: [
          { text: 'Measure the floor', done: false }, // unexpectedly different from what was sent!
          { text: 'Screws, 5 x 60 mm', done: true },
          { text: 'Four posts', done: false },
        ],
      },
      by: 'him',
      back: true,
    });
    let resolvePost1;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts.push(JSON.parse(init.body));
          if (posts.length === 1) return new Promise((r) => { resolvePost1 = () => r(jsonRes(diverged, 200)); });
          return jsonRes(diverged, 200);
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    clock.fireAll();
    await d.settle(10);
    store.toggle('h_q7m2x9k4ta', 'items', 2);
    resolvePost1();
    await d.settle(30);
    assert.equal(posts.length, 1, 'queued edit must not flush if 200 answer diverged from sent values');
    assert.deepEqual(store.snapshot().conflicts.h_q7m2x9k4ta?.ops.map((o) => o.text), ['Four posts']);
    store.dispose();
  });
});

test('case 3: stepBack stops if preceding flush ended in changed or error (never undoes hers)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 2, back: true });
    const v3Her = makeSnap({ rev: 3, by: 'her', back: true });
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (b.set) return jsonRes({ changed: true, ...v3Her }, 409);
          return jsonRes({ ...v1, rev: 4 }, 200);
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1); // pending in debounce
    await store.stepBack('h_q7m2x9k4ta'); // flushes first -> gets 409 changed -> MUST NOT send back:true!
    assert.equal(posts.length, 1, 'stepBack must NOT run after flush returned changed');
    assert.equal(posts[0].back, undefined);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 3);
    store.dispose();
  });
});

test('case 4: older rev from late fetchOne or fetchAll never overwrites newer rev', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    const v2 = makeSnap({ rev: 2, by: 'him', back: true });
    let resolveSlowOne, resolveSlowAll;
    let getOneCalls = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url === '/api/novie-tab/things') return new Promise((r) => { resolveSlowAll = () => r(jsonRes({ things: [v1] })); });
        if (url.startsWith('/api/novie-tab/thing?')) {
          getOneCalls += 1;
          if (getOneCalls === 1) return jsonRes(v2);
          return new Promise((r) => { resolveSlowOne = () => r(jsonRes(v1)); });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);

    const p1 = store.fetchOne('h_q7m2x9k4ta');
    const p2 = store.fetchAll();
    resolveSlowOne();
    resolveSlowAll();
    await Promise.all([p1, p2]);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2, 'lower rev must never replace newer rev');
    store.dispose();
  });
});

test('case 5: clear() on lock/sign-out invalidates in-flight answers (no stale write-back or stuck inFlight)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    let resolveGet, resolveAll;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url) => {
        if (url === '/api/novie-tab/things') return new Promise((r) => { resolveAll = () => r(jsonRes({ things: [makeSnap({ rev: 2 })] })); });
        if (url.startsWith('/api/novie-tab/thing?')) return new Promise((r) => { resolveGet = () => r(jsonRes(makeSnap({ rev: 2 }))); });
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    const allP = store.fetchAll();
    await d.settle(10);
    // User locks or signs out while both requests are still in flight!
    store.clear();
    assert.equal(store.snapshot().openId, null);
    assert.deepEqual(store.snapshot().openIds, []);
    // Old round answers arrive late.
    resolveGet();
    resolveAll();
    await allP;
    await d.settle(20);
    assert.deepEqual(store.snapshot().items, {}, 'late answer from before clear() must be dropped');
    assert.deepEqual(store.snapshot().openIds, [], 'openIds must remain empty after lock');
    store.dispose();
  });
});

test('case 6: network break / unknown fault keeps his words with uncertain conflict, asks thing again, and drops silently if already saved', async () => {
  // 6a: line breaks and server still has rev 1 -> uncertain conflict keeps his added text for "Make it again".
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    let gets = 0, posts = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) { gets += 1; return jsonRes(v1); }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts += 1;
          if (posts === 1) throw new Error('network down');
          const b = JSON.parse(init.body);
          return jsonRes({ ...v1, rev: 2, by: 'him', back: true, values: b.set, last: { added: ['Wood glue'], removed: [], ticked: [], unticked: [] } });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Wood glue');
    await d.settle(30);
    assert.equal(gets, 2, 'asked thing again after lost line');
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'his words kept in conflict');
    assert.equal(c.kind, 'uncertain', 'honestly marked uncertain');
    assert.equal(c.ops[0].text, 'Wood glue');
    // Repeating saves his exact words cleanly.
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined);
    store.dispose();
  });

  // 6b: line breaks, but server HAD saved rev 2 -> refetch sees his added item already there, drops conflict silently!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    const v2Saved = makeSnap({
      rev: 2,
      by: 'him',
      back: true,
      values: { items: [...v1.values.items, { text: 'Wood glue', done: false }] },
      last: { added: ['Wood glue'], removed: [], ticked: [], unticked: [] },
    });
    let gets = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) { gets += 1; return jsonRes(gets === 1 ? v1 : v2Saved); }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') throw new Error('response lost after save');
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Wood glue');
    await d.settle(30);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined, 'dropped silently once newest rev holds his change');
    assert.equal(store.snapshot().notices.h_q7m2x9k4ta, undefined);
    store.dispose();
  });
});

test('case 7: pending change within 250ms flushes immediately on visibility hidden and on closeThing', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    let cur = makeSnap({ rev: 1 });
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(cur);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          cur = { ...cur, rev: cur.rev + 1, by: 'him', back: true, values: b.set };
          return jsonRes(cur);
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    // Tick within 250ms, then tab becomes hidden -> must flush at once without waiting for timer!
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    assert.equal(posts.length, 0);
    clock.setVisible(false);
    store.onVisibilityChange();
    await d.settle(20);
    assert.equal(posts.length, 1, 'flushed immediately when tab hidden');

    // Return visible, tick again within 250ms, then close list -> must flush at once!
    clock.setVisible(true);
    store.onVisibilityChange();
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 2);
    assert.equal(posts.length, 1);
    store.closeThing();
    await d.settle(20);
    assert.equal(posts.length, 2, 'flushed immediately when closing the list');
    store.dispose();
  });
});

test('case 8: last closed list disappears on the left when status.things becomes [] (but stays when status.things is undefined)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const store = new NovieThingsStore({
      ...clock,
      fetch: async () => jsonRes({ things: [makeSnap()] }),
    });
    store.syncStatus([{ thing: 'h_q7m2x9k4ta', rev: 1 }]);
    await d.settle(20);
    assert.deepEqual(store.snapshot().openIds, ['h_q7m2x9k4ta']);
    // Empty array removes the last closed list.
    store.syncStatus([]);
    assert.deepEqual(store.snapshot().openIds, [], 'status.things=[] removes last closed list');

    // Re-populate, then status omits `things` (undefined, e.g. door restart): keep everything as it is!
    store.syncStatus([{ thing: 'h_q7m2x9k4ta', rev: 1 }]);
    await d.settle(20);
    assert.deepEqual(store.snapshot().openIds, ['h_q7m2x9k4ta']);
    store.syncStatus(undefined);
    assert.deepEqual(store.snapshot().openIds, ['h_q7m2x9k4ta'], 'status.things omitted keeps open lists untouched');
    store.dispose();
  });
});

test('case 9: duplicate item texts shifted by Novie are NOT blindly repeated onto the wrong item', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({
      rev: 1,
      values: {
        items: [
          { text: 'Buy milk', done: false },
          { text: 'Bread', done: false },
          { text: 'Buy milk', done: false },
        ],
      },
    });
    // Novie removed the first "Buy milk" (index 0), shifting index 2 down to index 1, OR removed index 2 leaving index 0!
    const v2Her = makeSnap({
      rev: 2,
      by: 'her',
      back: true,
      values: {
        items: [
          { text: 'Bread', done: false },
          { text: 'Buy milk', done: false },
        ],
      },
      last: { added: [], removed: ['Buy milk'], ticked: [], unticked: [] },
    });
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts.push(JSON.parse(init.body));
          if (posts.length === 1) return jsonRes({ changed: true, ...v2Her }, 409);
          return jsonRes({ ...v2Her, rev: 3, values: posts.at(-1).set });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    // He ticked the SECOND "Buy milk" (index 2).
    store.toggle('h_q7m2x9k4ta', 'items', 2);
    clock.fireAll();
    await d.settle(20);
    assert.equal(posts.length, 1);
    assert.ok(store.snapshot().conflicts.h_q7m2x9k4ta);

    // Repeating MUST NOT guess which "Buy milk" remains; must refuse to repeat and mark ambiguous!
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(posts.length, 1, 'must NOT post a guess onto an ambiguous duplicate item');
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta?.ambiguous, true, 'explains why it was not repeated');
    store.dispose();
  });
});

// ── REVIEW-2 tests (PROBE1–PROBE7 + signs/emoji parity + random-order fuzz) ────────────────

test('REVIEW-2 #1 (PROBE1A, PROBE1B, PROBE7): edits during stepBack flush or join conflict, and malformed 200 becomes uncertain', async () => {
  // PROBE1A: adding while stepBack is in flight -> stepBack succeeds -> queued add flushes right after on the new rev!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v2 = makeSnap({ rev: 2, back: true, values: { items: [{ text: 'Water', done: false }, { text: 'Soil', done: false }] } });
    const v3Back = makeSnap({ rev: 3, back: true, by: 'him', values: { items: [{ text: 'Water', done: false }] } });
    let resolveBack;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v2);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (b.back) return new Promise((r) => { resolveBack = () => r(jsonRes(v3Back)); });
          return jsonRes({ ...v3Back, rev: 4, values: b.set, by: 'him' });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const backP = store.stepBack('h_q7m2x9k4ta');
    await d.settle(10);
    assert.equal(posts.length, 1);
    assert.equal(store.addItem('h_q7m2x9k4ta', 'items', 'Buy milk'), true);
    resolveBack();
    await backP;
    await d.settle(30);
    assert.equal(posts.length, 2, 'add queued during stepBack must flush after stepBack finishes');
    assert.equal(posts[1].base, 3);
    assert.deepEqual(posts[1].set.items.map((x) => x.text), ['Water', 'Buy milk']);
    assert.deepEqual(store.valuesFor('h_q7m2x9k4ta').items.map((x) => x.text), ['Water', 'Buy milk']);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 4);
    store.dispose();
  });

  // PROBE1B: adding while stepBack is in flight -> stepBack gets 409 changed -> Novie's new snapshot is shown AND his add joins conflict!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v2 = makeSnap({ rev: 2, back: true, values: { items: [{ text: 'Water', done: false }] } });
    const v3Her = makeSnap({ rev: 3, back: true, by: 'her', values: { items: [{ text: 'Water', done: false }, { text: 'Her item', done: false }] } });
    let resolveBack;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v2);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (b.back) return new Promise((r) => { resolveBack = () => r(jsonRes({ changed: true, ...v3Her }, 409)); });
          return jsonRes({ ...v3Her, rev: 4, values: b.set, by: 'him' });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const backP = store.stepBack('h_q7m2x9k4ta');
    await d.settle(10);
    store.addItem('h_q7m2x9k4ta', 'items', 'Buy milk');
    resolveBack();
    await backP;
    await d.settle(30);
    // Novie's item MUST be visible on screen (never hidden behind stale draft) and Buy milk MUST be in conflict!
    assert.deepEqual(store.valuesFor('h_q7m2x9k4ta').items.map((x) => x.text), ['Water', 'Her item']);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c);
    assert.ok(c.ops.some((o) => o.kind === 'add' && o.text === 'Buy milk'), 'Buy milk kept in conflict');
    assert.ok(c.ops.some((o) => o.kind === 'back'), 'refused back kept in conflict');
    // Repeating conflict must save Buy milk WITHOUT ever sending back:true!
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    assert.equal(posts.length, 2);
    assert.equal(posts[1].back, undefined, 'repeatConflict must never replay back');
    assert.deepEqual(posts[1].set.items.map((x) => x.text), ['Water', 'Her item', 'Buy milk']);
    store.dispose();
  });

  // PROBE7: HTTP 200 with malformed/truncated JSON body on POST /thing -> treated as uncertain + refetches thing!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    let gets = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) { gets += 1; return jsonRes(v1); }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          return new Response('{truncated', { status: 200, headers: { 'content-type': 'application/json' } });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Wood glue');
    await d.settle(30);
    assert.equal(gets, 2, 'malformed 200 triggers refetch of thing');
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.equal(c?.kind, 'uncertain', 'malformed 200 keeps his change as uncertain');
    assert.equal(c?.ops[0]?.text, 'Wood glue');
    assert.deepEqual(store.valuesFor('h_q7m2x9k4ta').items.map((x) => x.text), v1.values.items.map((x) => x.text), 'no stuck draft');
    store.dispose();
  });
});

test('REVIEW-2 #2 (PROBE2A, PROBE2B, PROBE2C): [add X, tick X] repeats cleanly, removed item says gone, new tick never erases old unsaved text', async () => {
  // PROBE2A: [add "Buy soil", tick "Buy soil"] across an in-flight POST that hits 409 changed.
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }] } });
    const v2Her = makeSnap({ rev: 2, by: 'her', values: { items: [{ text: 'Water', done: false }, { text: 'Her note', done: false }] } });
    let resolvePost1;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (posts.length === 1) return new Promise((r) => { resolvePost1 = () => r(jsonRes({ changed: true, ...v2Her }, 409)); });
          return jsonRes({ ...v2Her, rev: 3, by: 'him', back: true, values: b.set });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Buy soil');
    await d.settle(10);
    // Tick the newly added item at index 1 while POST #1 is in flight.
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    resolvePost1();
    await d.settle(30);
    assert.ok(store.snapshot().conflicts.h_q7m2x9k4ta);
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined, 'no false ambiguous conflict');
    assert.equal(posts.length, 2);
    assert.deepEqual(posts[1].set.items, [
      { text: 'Water', done: false },
      { text: 'Her note', done: false },
      { text: 'Buy soil', done: true },
    ]);
    store.dispose();
  });

  // PROBE2B: Ticking an item Novie removed -> Make it again says it is gone instead of silently vanishing!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }, { text: 'Buy soil', done: false }] } });
    const v2Her = makeSnap({ rev: 2, by: 'her', values: { items: [{ text: 'Water', done: false }] }, last: { added: [], removed: ['Buy soil'], ticked: [], unticked: [] } });
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') return jsonRes({ changed: true, ...v2Her }, 409);
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    clock.fireAll();
    await d.settle(20);
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(20);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'removed item conflict stays visible instead of vanishing silently');
    assert.deepEqual(c.missing, ['Buy soil'], 'names the item that is gone');
    assert.equal(c.canRepeat, false, 'no Make it again for a gone item');
    store.dispose();
  });

  // PROBE2C: Ticking another item while an unsaved conflict is open must NEVER erase the old unsaved text!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }] } });
    const v2Her = makeSnap({ rev: 2, by: 'her', values: { items: [{ text: 'Water', done: false }, { text: 'Her item', done: false }] } });
    let posts = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts += 1;
          const b = JSON.parse(init.body);
          if (posts === 1) return jsonRes({ changed: true, ...v2Her }, 409);
          return jsonRes({ ...v2Her, rev: 3, by: 'him', back: true, values: b.set });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Lost item');
    await d.settle(20);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta?.ops[0]?.text, 'Lost item');
    // Now he ticks Water while the conflict is showing.
    store.toggle('h_q7m2x9k4ta', 'items', 0);
    clock.fireAll();
    await d.settle(20);
    // Water is saved, AND Lost item is STILL in the conflict banner!
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.values.items[0].done, true);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'new tick must not erase existing unsaved conflict');
    assert.equal(c.ops[0]?.text, 'Lost item');
    store.dispose();
  });
});

test('REVIEW-2 #3 (PROBE3A, PROBE3B): other device says another device (never Novie), and uncertain stepBack checks exact rev & values', async () => {
  // PROBE3A: 409 changed with by === "him" shows "another device of yours", NOT "Novie"!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingHost } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    const clock = fakeClock();
    const v3 = makeSnap({ rev: 3, by: 'him', back: true });
    const v4Other = makeSnap({ rev: 4, by: 'him', back: true, values: { items: [...v3.values.items, { text: 'From phone', done: false }] } });
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v3);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') return jsonRes({ changed: true, ...v4Other }, 409);
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const E = d.React.createElement;
    await d.mount(E(NovieThingHost, { store, side: true }));
    store.addItem('h_q7m2x9k4ta', 'items', 'From laptop');
    await d.settle(30);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta?.by, 'him');
    const banner = d.q('[data-novie-thing-conflict]');
    assert.ok(banner, 'conflict banner rendered');
    assert.match(banner.textContent, /another device/i, 'mentions another device of yours');
    assert.doesNotMatch(banner.textContent, /Novie changed/i, 'never blames Novie when by === him');
    store.dispose();
  });

  // PROBE3B: uncertain stepBack is NOT cleared when Device B ticks an item (rev=4, by='him', wrong values)!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v3 = makeSnap({ rev: 3, by: 'him', back: true });
    const v4DeviceBTick = makeSnap({
      rev: 4,
      by: 'him',
      back: true,
      values: { items: v3.values.items.map((it, i) => (i === 1 ? { ...it, done: true } : it)) },
    });
    let gets = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) { gets += 1; return jsonRes(gets === 1 ? v3 : v4DeviceBTick); }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') throw new Error('line broke');
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    await store.stepBack('h_q7m2x9k4ta');
    await d.settle(30);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'uncertain stepBack must NOT be cleared just because rev=4 has by=him');
    assert.equal(c.kind, 'uncertain');
    assert.equal(c.canRepeat, false);
    store.dispose();
  });
});

test('REVIEW-2 #4 (PROBE4): refused stepBack shows plain note with Dismiss ONLY (no Make it again, repeatConflict is a no-op)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingHost } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    const clock = fakeClock();
    const v3 = makeSnap({ rev: 3, back: true });
    const v4Her = makeSnap({ rev: 4, by: 'her', back: true, values: { items: [...v3.values.items, { text: 'Her new line', done: false }] } });
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v3);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts.push(JSON.parse(init.body));
          return jsonRes({ changed: true, ...v4Her }, 409);
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const E = d.React.createElement;
    await d.mount(E(NovieThingHost, { store, side: true }));
    await store.stepBack('h_q7m2x9k4ta');
    await d.settle(30);

    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta?.canRepeat, false);
    assert.equal(d.q('[data-novie-thing-repeat]'), null, 'NO Make it again button after refused step back');
    assert.ok(d.q('[data-novie-thing-dismiss]'), 'Dismiss button present');
    assert.ok(d.q('[data-novie-thing-back]'), 'normal One step back button remains in footer');
    // Calling repeatConflict programmatically must also refuse to re-send back:true!
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(20);
    assert.equal(posts.length, 1, 'repeatConflict never sends a second back:true');
    store.dispose();
  });
});

test('REVIEW-2 #5 (PROBE5A, PROBE5B): bad_thing/bad_request restores text to box; multi-sign emoji works and invisible/LS/PS refused at box', async () => {
  // PROBE5A: bad_thing and bad_request put his added text back into the input box!
  for (const [code, status] of [['bad_thing', 422], ['bad_request', 400]]) {
    await withDom(server, { role: 'admin' }, async (d) => {
      const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
      const clock = fakeClock();
      const v1 = makeSnap({ rev: 1 });
      const store = new NovieThingsStore({
        ...clock,
        debounceMs: 10,
        pollMs: 60_000,
        fetch: async (url, init) => {
          if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
          if (url === '/api/novie-tab/thing' && init?.method === 'POST') return jsonRes({ event: 'error', code }, status);
          return jsonRes({}, 404);
        },
      });
      store.openThing('h_q7m2x9k4ta');
      await d.settle(20);
      store.addItem('h_q7m2x9k4ta', 'items', 'Buy organic soil for Bertha');
      await d.settle(30);
      assert.equal(store.snapshot().inputs.h_q7m2x9k4ta?.items, 'Buy organic soil for Bertha', `${code} restores text into input box`);
      assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined, `${code} must not show fake connection-broke conflict`);
      assert.equal(store.snapshot().notices.h_q7m2x9k4ta, 'bad_thing', `${code} shows plain bad_thing notice`);
      store.dispose();
    });
  }

  // PROBE5B: multi-sign emoji (ZWJ U+200D, VS16 U+FE0F) accepted; invisible & U+2028/U+2029 refused with plain message at box!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { cleanNewItemText, NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingHost } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    // Multi-sign emoji must PASS!
    for (const good of ['Fix 🍋‍🟩', 'Family 👨‍👩‍👧‍👦', 'Heart ❤️‍🔥', 'Coder 👩‍💻', 'Flag 🏳️‍🌈', 'Wave 👋🏽']) {
      assert.equal(cleanNewItemText(good), good, `emoji should be accepted: ${good}`);
    }
    // Every disallowed invisible/control/LS/PS char must FAIL before sending!
    for (const bad of ['Buy \u200bsoil', 'Buy \u200csoil', 'Buy \u200esoil', 'Buy \u200fsoil', 'a\u2028b', 'a\u2029b', 'a\u202eb', 'a\ufeffb', 'a\u00adb', 'a\u0085b', '\u200d', '\ufe0f']) {
      assert.equal(cleanNewItemText(bad), null, `disallowed text must be refused: ${JSON.stringify(bad)}`);
    }
    // In UI, typing a disallowed char shows plain words right at the box and never submits!
    const clock = fakeClock();
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(makeSnap());
        if (init?.method === 'POST') posts.push(init.body);
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const E = d.React.createElement;
    await d.mount(E(NovieThingHost, { store, side: true }));
    store.setInput('h_q7m2x9k4ta', 'items', 'Buy \u200bsoil');
    await d.settle(20);
    const errEl = d.q('[data-novie-thing-input-error="bad_chars"]');
    assert.ok(errEl, 'shows plain error right at the input box before sending');
    assert.equal(posts.length, 0);
    store.dispose();
  });
});

test('REVIEW-2 #6 (PROBE6): status.things missing keeps open lists & pending edits; array without list waits for in-flight edit', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1 });
    let resolvePost;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts.push(JSON.parse(init.body));
          return new Promise((r) => { resolvePost = () => r(jsonRes({ event: 'error', code: 'not_found' }, 409)); });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 1);
    // Door restarts -> status.things is undefined for a poll: MUST keep list open, no false closedNotice, pending edit kept!
    store.syncStatus(undefined);
    assert.equal(store.snapshot().openId, 'h_q7m2x9k4ta');
    assert.deepEqual(store.snapshot().openIds, ['h_q7m2x9k4ta']);
    assert.equal(store.snapshot().closedNotice, null);
    assert.equal(store.valuesFor('h_q7m2x9k4ta').items[1].done, true);

    // Explicit empty array while his edit is still queued/in-flight -> MUST NOT slam shut ahead of his POST!
    store.syncStatus([]);
    assert.equal(store.snapshot().openId, 'h_q7m2x9k4ta', 'does not close while change is queued');
    clock.fireAll();
    await d.settle(10);
    assert.equal(posts.length, 1, 'his edit is still sent to the door');
    store.syncStatus([]);
    assert.equal(store.snapshot().openId, 'h_q7m2x9k4ta', 'does not close while POST is in flight');
    // Once the door itself confirms not_found, it closes cleanly.
    resolvePost();
    await d.settle(20);
    assert.equal(store.snapshot().openId, null);
    assert.deepEqual(store.snapshot().closedNotice, { title: 'Garden shed' });
    store.dispose();
  });
});

test('REVIEW-2 #7: randomized interleaving (300 runs) — every change is saved, shown as unsaved, or dismissed (prints seed when red)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const mulberry32 = (seed) => {
      let a = seed >>> 0;
      return () => {
        a = (a + 0x6d2b79f5) >>> 0;
        let t = Math.imul(a ^ (a >>> 15), 1 | a);
        t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
      };
    };
    const clone = (x) => JSON.parse(JSON.stringify(x));
    const fastJson = (body, status = 200) => ({
      ok: status >= 200 && status < 300,
      status,
      json: async () => clone(body),
    });
    const fastBadJson = (status = 200) => ({
      ok: status >= 200 && status < 300,
      status,
      json: async () => { throw new SyntaxError('truncated'); },
    });
    const singleSeed = process.env.NOVIE_THINGS_SEED ? Number(process.env.NOVIE_THINGS_SEED) : null;
    const totalRuns = process.env.NOVIE_THINGS_RUNS ? Number(process.env.NOVIE_THINGS_RUNS) : 300;
    const seeds = singleSeed !== null ? [singleSeed] : Array.from({ length: totalRuns }, (_, i) => 0x51a70001 + i * 7919);

    for (let runIdx = 0; runIdx < seeds.length; runIdx += 1) {
      const seed = seeds[runIdx];
      const rng = mulberry32(seed);
      const pick = (n) => Math.floor(rng() * n);
      let stepIdx = 0;
      try {
        const clock = fakeClock();
        const versions = [makeSnap({
          rev: 1,
          back: false,
          values: { items: [{ text: 'Alpha', done: false }, { text: 'Beta', done: true }] },
          last: { added: ['Alpha', 'Beta'], removed: [], ticked: [], unticked: [] },
        })];
        const curDoor = () => versions[versions.length - 1];
        const everSavedAdds = new Set();
        const hisAdds = new Set();
        const uncertainAdds = new Map();
        /** Every tick and untick he has asked for, as "text:state" (for the "touch only what he asked for" check). */
        const hisTicks = new Set();
        /** Last tick/untick state HE asked for per item text. */
        const lastWantedTick = new Map();
        const dismissedAdds = new Set();
        const untouched = [];
        const network = []; // queued callbacks

        const flushMicrotasks = async () => {
          for (let m = 0; m < 8; m += 1) await Promise.resolve();
        };

        const recordToggle = (idx) => {
          const list = store.valuesFor('h_q7m2x9k4ta').items || [];
          if (idx < 0 || idx >= list.length) return;
          const text = list[idx].text;
          const want = !list[idx].done;
          hisTicks.add(`${text}:${want}`);
          const doorItem = curDoor().values.items.find((it) => it.text === text);
          const prevWanted = lastWantedTick.get(text);
          // If he toggled back to the state already standing on the door after an unsaved opposite toggle, he undid himself.
          const undidSelf = !!prevWanted && prevWanted.want === !want && !!doorItem && doorItem.done === want;
          lastWantedTick.set(text, {
            want,
            askedAtRev: curDoor().rev,
            savedAfter: false,
            dismissed: false,
            undidSelf,
            undoneByBack: false,
            uncertainAtRev: null,
          });
          store.toggle('h_q7m2x9k4ta', 'items', idx);
        };

        const doorHerEdit = (forceAdd = false) => {
          const prev = curDoor();
          const items = clone(prev.values.items);
          const action = forceAdd ? 0 : pick(4);
          let last = { added: [], removed: [], ticked: [], unticked: [] };
          // Occasionally Novie adds the same text as an unsaved add of his (unticked), testing R2_PROBE2A.
          const unsavedAdd = [...hisAdds].find((t) => !everSavedAdds.has(t) && !items.some((it) => it.text === t));
          if (!forceAdd && action === 3 && unsavedAdd && items.length < 25) {
            items.push({ text: unsavedAdd, done: false });
            last.added.push(unsavedAdd);
          } else if (action === 0 && items.length < 25) {
            const text = `Her_${prev.rev + 1}`;
            items.push({ text, done: false });
            last.added.push(text);
          } else if (action === 1 && items.length > 0) {
            const idx = pick(items.length);
            items[idx].done = !items[idx].done;
            (items[idx].done ? last.ticked : last.unticked).push(items[idx].text);
          } else if (items.length > 1) {
            const idx = pick(items.length);
            const [rem] = items.splice(idx, 1);
            last.removed.push(rem.text);
          }
          versions.push({ ...prev, rev: prev.rev + 1, by: 'her', back: true, values: { items }, last });
        };

        const doorOtherDeviceEdit = () => {
          const prev = curDoor();
          const items = clone(prev.values.items);
          if (items.length > 0 && rng() < 0.6) {
            const idx = pick(items.length);
            items[idx].done = !items[idx].done;
            const last = { added: [], removed: [], ticked: items[idx].done ? [items[idx].text] : [], unticked: items[idx].done ? [] : [items[idx].text] };
            versions.push({ ...prev, rev: prev.rev + 1, by: 'him', back: true, values: { items }, last });
          } else if (items.length < 25) {
            const text = `OtherDev_${prev.rev + 1}`;
            items.push({ text, done: false });
            versions.push({ ...prev, rev: prev.rev + 1, by: 'him', back: true, values: { items }, last: { added: [text], removed: [], ticked: [], unticked: [] } });
          }
        };

        let dropResponses = true;
        const store = new NovieThingsStore({
          ...clock,
          debounceMs: 10,
          pollMs: 60_000,
          fetch: (url, init) => new Promise((resolve, reject) => {
            const method = init?.method ?? 'GET';
            const rawBody = init?.body ? JSON.parse(init.body) : null;
            // Execute against model door either on arrival or drop before arrival.
            const roll = dropResponses ? rng() : 0.99;
            if (method === 'GET') {
              const snapAtRequest = clone(curDoor());
              network.push(() => {
                if (dropResponses && roll < 0.12) { reject(new Error('get dropped')); return; }
                resolve(url === '/api/novie-tab/things' ? fastJson({ things: [snapAtRequest] }) : fastJson(snapAtRequest));
              });
              return;
            }
            // POST /thing
            network.push(() => {
              const markDroppedUncertain = () => {
                const activeItems = [...(rawBody?.set?.items || []), ...(store.valuesFor('h_q7m2x9k4ta').items || [])];
                for (const it of activeItems) {
                  if (hisAdds.has(it.text) && !uncertainAdds.has(it.text)) uncertainAdds.set(it.text, rawBody.base);
                  const entry = lastWantedTick.get(it.text);
                  if (entry && entry.want === it.done && entry.uncertainAtRev === null) {
                    entry.uncertainAtRev = rawBody.base;
                  }
                }
              };
              if (dropResponses && roll < 0.12) { markDroppedUncertain(); reject(new Error('line broke before door')); return; }
              const cur = curDoor();
              let response;
              if (rawBody.back === true) {
                if (rawBody.base !== cur.rev) {
                  response = fastJson({ changed: true, ...clone(cur) }, 409);
                } else if (versions.length < 2) {
                  response = fastJson({ event: 'error', code: 'bad_thing' }, 422);
                } else {
                  const prev = versions[versions.length - 2];
                  const next = { ...clone(prev), rev: cur.rev + 1, by: 'him', back: true };
                  versions.push(next);
                  // A saved stepBack undoes previously accepted states (not unsaved conflicts).
                  for (const entry of lastWantedTick.values()) if (entry.savedAfter) entry.undoneByBack = true;
                  response = fastJson(clone(next));
                }
              } else {
                if (rawBody.base !== cur.rev) {
                  response = fastJson({ changed: true, ...clone(cur) }, 409);
                } else {
                  const nextItems = clone(rawBody.set.items);
                  // Simulate a door occasionally refusing an add with bad_thing (e.g. list full / 64 KB limit).
                  const isAdding = nextItems.length > cur.values.items.length;
                  if (dropResponses && isAdding && roll >= 0.72) {
                    resolve(fastJson({ event: 'error', code: 'bad_thing' }, 422));
                    return;
                  }
                  // What he saves may change only what he asked for: nothing of hers is rewritten, moved, or ticked back without a word.
                  cur.values.items.forEach((it, i) => {
                    if (nextItems[i]?.text !== it.text) untouched.push(`"${it.text}" was rewritten or moved in rev ${cur.rev}`);
                    else if (nextItems[i].done !== it.done && !hisTicks.has(`${it.text}:${nextItems[i].done}`)) untouched.push(`"${it.text}" was set to ${nextItems[i].done} in rev ${cur.rev}, which he never asked for`);
                  });
                  for (const it of nextItems.slice(cur.values.items.length)) if (!hisAdds.has(it.text)) untouched.push(`"${it.text}" came back, and he didn't add it`);
                  for (const it of nextItems) {
                    if (hisAdds.has(it.text)) everSavedAdds.add(it.text);
                    const wanted = lastWantedTick.get(it.text);
                    if (wanted && wanted.want === it.done) wanted.savedAfter = true;
                  }
                  const same = JSON.stringify(nextItems) === JSON.stringify(cur.values.items);
                  if (same) {
                    response = fastJson(clone(cur));
                  } else {
                    const next = { ...clone(cur), rev: cur.rev + 1, by: 'him', back: true, values: { items: nextItems } };
                    versions.push(next);
                    response = fastJson(clone(next));
                  }
                }
              }
              if (dropResponses && roll < 0.22) { markDroppedUncertain(); reject(new Error('line broke after door')); return; }
              if (dropResponses && roll < 0.28) { markDroppedUncertain(); resolve(fastBadJson(200)); return; }
              resolve(response);
            });
          }),
        });

        let addSeq = 0;
        let maxSeenRev = 0;
        const assertStepInvariants = () => {
          assert.deepEqual(untouched, [], 'his change touched something of hers');
          const st = store.snapshot();
          const item = st.items.h_q7m2x9k4ta;
          if (item) {
            assert.ok(item.rev >= maxSeenRev, `rev went backwards from ${maxSeenRev} to ${item.rev}`);
            maxSeenRev = item.rev;
          }
          const c = st.conflicts.h_q7m2x9k4ta;
          if (c && c.ops.every((o) => o.kind === 'back')) {
            assert.equal(c.canRepeat, false, 'back-only conflict must never allow repeat');
          }
          if (c?.kind === 'uncertain') {
            for (const op of c.ops) {
              if (op.kind === 'tick' || op.kind === 'untick') {
                const entry = lastWantedTick.get(op.text);
                if (entry && entry.uncertainAtRev === null) entry.uncertainAtRev = c.baseRev;
              }
            }
          }
          if (c?.missing && item) {
            const serverTexts = new Set((item.values.items || []).map((x) => x.text));
            for (const m of c.missing) {
              assert.ok(!serverTexts.has(m), `item "${m}" is on server rev ${item.rev} yet falsely marked missing`);
            }
          }
        };

        store.openThing('h_q7m2x9k4ta');
        // Deliver initial GET so list is loaded.
        while (network.length) { network.shift()(); await flushMicrotasks(); }
        assertStepInvariants();

        const steps = 25 + pick(15);
        for (stepIdx = 1; stepIdx <= steps; stepIdx += 1) {
          const action = pick(13);
          if (action === 0 || action === 1) {
            const list = store.valuesFor('h_q7m2x9k4ta').items || [];
            if (list.length > 0) recordToggle(pick(list.length));
          } else if (action === 2) {
            const boxed = (store.snapshot().inputs.h_q7m2x9k4ta?.items || '').trim();
            const text = boxed || (() => { addSeq += 1; return addSeq % 5 === 0 ? `His_${runIdx}_${addSeq} 🍋‍🟩` : `His_${runIdx}_${addSeq}`; })();
            if (boxed) for (const k of [...lastWantedTick.keys()]) if (hisAdds.has(k) && boxed.includes(k)) lastWantedTick.delete(k);
            if (store.addItem('h_q7m2x9k4ta', 'items', text)) {
              hisAdds.add(text);
              // Sometimes tick the newly added item immediately inside the same moment (tests [add X, tick X]).
              if (rng() < 0.45) {
                const list = store.valuesFor('h_q7m2x9k4ta').items || [];
                const idx = list.findIndex((it) => it.text === text);
                if (idx >= 0) recordToggle(idx);
              }
            }
          } else if (action === 3) {
            void store.stepBack('h_q7m2x9k4ta');
          } else if (action === 4) {
            doorHerEdit();
          } else if (action === 5) {
            doorOtherDeviceEdit();
          } else if (action === 6) {
            const c = store.snapshot().conflicts.h_q7m2x9k4ta;
            if (c?.canRepeat) {
              const prevOps = c.ops;
              store.repeatConflict('h_q7m2x9k4ta');
              const afterC = store.snapshot().conflicts.h_q7m2x9k4ta;
              const nowMissing = new Set(afterC?.missing || []);
              if (!afterC?.ambiguous) {
                for (const op of prevOps) {
                  if ((op.kind === 'tick' || op.kind === 'untick') && !nowMissing.has(op.text)) {
                    const want = op.kind === 'tick';
                    hisTicks.add(`${op.text}:${want}`);
                    lastWantedTick.set(op.text, {
                      want,
                      askedAtRev: curDoor().rev,
                      savedAfter: false,
                      dismissed: false,
                      undidSelf: false,
                      undoneByBack: false,
                      uncertainAtRev: null,
                    });
                  }
                }
              }
            }
          } else if (action === 7) {
            const c = store.snapshot().conflicts.h_q7m2x9k4ta;
            if (c && rng() < 0.35) {
              for (const op of c.ops) {
                if (op.kind === 'add') dismissedAdds.add(op.text);
                if (op.kind === 'tick' || op.kind === 'untick') {
                  const entry = lastWantedTick.get(op.text);
                  if (entry) entry.dismissed = true;
                }
              }
              for (const m of c.missing || []) {
                const entry = lastWantedTick.get(m);
                if (entry) entry.dismissed = true;
              }
              store.dismissConflict('h_q7m2x9k4ta');
            }
          } else if (action === 8) {
            if (rng() < 0.4) store.syncStatus(undefined);
            else store.syncStatus([{ thing: 'h_q7m2x9k4ta', rev: curDoor().rev }]);
          } else if (action === 9) {
            // Tick + immediate add inside 250 ms debounce (mixed batch; exercises bad_thing on mixed batch).
            const list = store.valuesFor('h_q7m2x9k4ta').items || [];
            if (list.length > 0) recordToggle(pick(list.length));
            const boxed = (store.snapshot().inputs.h_q7m2x9k4ta?.items || '').trim();
            const text = boxed || `His_${runIdx}_${++addSeq}`;
            if (boxed) for (const k of [...lastWantedTick.keys()]) if (hisAdds.has(k) && boxed.includes(k)) lastWantedTick.delete(k);
            if (store.addItem('h_q7m2x9k4ta', 'items', text)) hisAdds.add(text);
          } else if (action === 10) {
            // Tick inside 250 ms debounce, background fetch brings Novie's new item, then tick her new item!
            const listBefore = store.valuesFor('h_q7m2x9k4ta').items || [];
            if (listBefore.length > 0) recordToggle(pick(listBefore.length));
            doorHerEdit(true);
            const beforeLen = network.length;
            void store.fetchOne('h_q7m2x9k4ta');
            if (network.length > beforeLen) {
              const fn = network.pop();
              fn();
              await flushMicrotasks();
            }
            const listAfter = store.valuesFor('h_q7m2x9k4ta').items || [];
            if (listAfter.length > 0) recordToggle(listAfter.length - 1);
          } else {
            clock.fireAll();
          }
          // Randomly deliver 0..2 queued network responses in random order!
          const deliverCount = pick(3);
          for (let k = 0; k < deliverCount && network.length > 0; k += 1) {
            const idx = pick(network.length);
            const [fn] = network.splice(idx, 1);
            fn();
            await flushMicrotasks();
          }
          assertStepInvariants();
        }

        // Settle: disable drops, fire debounce timers (not the 60s poll timer), and deliver all remaining responses until quiescent.
        dropResponses = false;
        for (let guard = 0; guard < 60; guard += 1) {
          clock.fireDebounce();
          while (network.length > 0) {
            network.shift()();
            await flushMicrotasks();
          }
          await flushMicrotasks();
          if (network.length === 0 && !store.snapshot().saving.h_q7m2x9k4ta) {
            clock.fireDebounce();
            await flushMicrotasks();
            if (network.length === 0 && !store.snapshot().saving.h_q7m2x9k4ta) break;
          }
        }
        assert.equal(network.length, 0, 'all queued network responses delivered');
        assertStepInvariants();

        // Final invariant 1: EVERY item he added is either saved on the door, shown as unsaved in conflict, restored in input, or dismissed by him!
        const finalState = store.snapshot();
        assert.equal(finalState.saving.h_q7m2x9k4ta, undefined, 'no stuck saving flag after settle');
        const finalConflict = finalState.conflicts.h_q7m2x9k4ta;
        const conflictAdds = new Set((finalConflict?.ops || []).filter((o) => o.kind === 'add').map((o) => o.text));
        const conflictTicks = new Set((finalConflict?.ops || []).filter((o) => o.kind === 'tick' || o.kind === 'untick').map((o) => o.text));
        const conflictMissing = new Set(finalConflict?.missing || []);
        const inputVal = finalState.inputs.h_q7m2x9k4ta?.items || '';
        const hasWord = (set, text) => set.has(text) || [...set].some((s) => s.includes(text));
        for (const text of hisAdds) {
          const uncBase = uncertainAdds.get(text);
          const confirmedUncertainAdd = uncBase !== undefined && versions.some((v) => v.rev > uncBase && v.values.items.some((it) => it.text === text));
          const accounted = hasWord(everSavedAdds, text) || confirmedUncertainAdd || hasWord(conflictAdds, text) || hasWord(dismissedAdds, text) || inputVal.includes(text);
          assert.ok(accounted, `his added item "${text}" was silently lost!`);
        }
        // Final invariant 2: EVERY tick/untick he asked for ends in one of: saved in an accepted door save (or confirmed uncertain on a strictly newer rev),
        // shown as not saved / gone from the list, dismissed by him, or undone by himself (including a saved step back)!
        for (const [text, entry] of lastWantedTick) {
          const confirmedUncertainOnDoor = entry.uncertainAtRev !== null
            && versions.some((v) => v.rev > entry.uncertainAtRev && v.values.items.some((it) => it.text === text && it.done === entry.want));
          const returnedNewAddToBox = hisAdds.has(text) && inputVal.includes(text);
          const accounted = entry.savedAfter
            || confirmedUncertainOnDoor
            || conflictTicks.has(text)
            || conflictMissing.has(text)
            || entry.dismissed
            || entry.undoneByBack
            || entry.undidSelf
            || returnedNewAddToBox;
          assert.ok(accounted, `his tick "${text}" -> ${entry.want} was silently lost!`);
        }
        // Final displayed list equals door's current items (no stale optimistic ghost left behind after settle).
        const shown = (store.valuesFor('h_q7m2x9k4ta').items || []).map((x) => `${x.text}:${x.done}`);
        const serverKnown = (finalState.items.h_q7m2x9k4ta?.values.items || []).map((x) => `${x.text}:${x.done}`);
        assert.deepEqual(shown, serverKnown, 'after settle with no active queue, displayed list matches server truth');
        store.dispose();
      } catch (err) {
        const msg = `Random-order fuzz FAILED — Seed ${seed} (run ${runIdx + 1}/${seeds.length}, step ${stepIdx}): ${err.message}`;
        console.error(msg);
        throw new Error(msg);
      }
    }
  });
});

// ── REVIEW-3 exact probes (R2_PROBE1, R2_PROBE2A/2B, R2_PROBE3) + Note 1 ──────────────────

test('R3_PROBE1: the answer to his first change comes after the page has seen newer versions; his tick on her new item goes out on the version he saw', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock(), it = (text, done = false) => ({ text, done }), last = { added: [], removed: [], ticked: [], unticked: [] }, id = 'h_q7m2x9k4ta';
    const v1 = makeSnap({ rev: 1, values: { items: [it('A'), it('B')] } });
    const v2 = makeSnap({ rev: 2, by: 'him', back: true, values: { items: [it('A', true), it('B')] }, last: { ...last, ticked: ['A'] } });
    const v3 = makeSnap({ rev: 3, by: 'her', back: true, values: { items: [it('A', true), it('B'), it('X')] }, last: { ...last, added: ['X'] } });
    const seen = [v1, v2, v3], posts = []; let answer; const late = new Promise((r) => { answer = r; });
    const store = new NovieThingsStore({ ...clock, debounceMs: 250, pollMs: 60_000, fetch: async (url, init) => {
      if (init?.method !== 'POST') return jsonRes(seen.length > 1 ? seen.shift() : seen[0]);
      const b = JSON.parse(init.body); posts.push(b);
      if (posts.length === 1) { await late; return jsonRes(v2); }
      return b.base === 3 ? jsonRes({ ...v3, rev: 4, by: 'him', values: b.set, last: { ...last, ticked: ['X'] } }) : jsonRes({ changed: true, ...v3 }, 409);
    } });
    store.openThing(id); await d.settle(20); store.toggle(id, 'items', 0); clock.fireDebounce(); await d.settle(20); assert.equal(posts.length, 1);
    await store.fetchOne(id); await store.fetchOne(id); assert.equal(store.snapshot().items[id].rev, 3);
    store.toggle(id, 'items', 2); clock.fireDebounce(); await d.settle(20); assert.equal(posts.length, 1, 'one after the other');
    answer(); await d.settle(40);
    assert.equal(store.snapshot().conflicts[id], undefined, 'nothing is called gone or refused'); assert.deepEqual(posts.map((b) => b.base), [1, 3]);
    assert.deepEqual(store.valuesFor(id).items, [it('A', true), it('B'), it('X', true)]); store.dispose();
  });
});

test('REVIEW-3 #1 (R2_PROBE1): changes built on different revs split at builtAtRev (never falsely mark Novie new item missing)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'A', done: false }, { text: 'B', done: false }] } });
    const v2Her = makeSnap({
      rev: 2,
      by: 'her',
      back: true,
      values: { items: [{ text: 'A', done: false }, { text: 'B', done: false }, { text: 'X', done: false }] },
      last: { added: ['X'], removed: [], ticked: [], unticked: [] },
    });
    let getCalls = 0;
    const posts = [];
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) {
          getCalls += 1;
          return jsonRes(getCalls === 1 ? v1 : v2Her);
        }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          const b = JSON.parse(init.body);
          posts.push(b);
          if (b.base !== 2) return jsonRes({ changed: true, ...v2Her }, 409);
          return jsonRes({ ...v2Her, rev: 3, by: 'him', back: true, values: b.set });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    // He ticks A on rev 1 (inside 250ms debounce).
    store.toggle('h_q7m2x9k4ta', 'items', 0);
    // Background fetch brings Novie's rev 2 with new item X.
    await store.fetchOne('h_q7m2x9k4ta');
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.rev, 2);
    // He ticks X (index 2 on rev 2).
    store.toggle('h_q7m2x9k4ta', 'items', 2);
    // Debounce fires: tick A (base 1) sends by itself, hits 409 changed, and tick X MUST NOT be marked missing!
    clock.fireDebounce();
    await d.settle(30);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'conflict shown');
    assert.equal(c.missing, undefined, 'X is on rev 2 and must NEVER be falsely marked missing');
    assert.deepEqual(c.ops.map((o) => o.text), ['A', 'X']);
    // Make it again saves BOTH A and X cleanly!
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined, 'no remaining conflict after repeat');
    assert.deepEqual(store.snapshot().items.h_q7m2x9k4ta.values.items, [
      { text: 'A', done: true },
      { text: 'B', done: false },
      { text: 'X', done: true },
    ]);
    store.dispose();
  });
});

test('REVIEW-3 #2 (R2_PROBE2A & R2_PROBE2B): uncertain confirmation checks added item done state and last desired state for [tick, untick]', async () => {
  // R2_PROBE2A: [add "Soil", tick "Soil"] drops on the wire; Novie adds "Soil" (done: false) + another edit -> MUST NOT clear as saved!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }] } });
    const v3Her = makeSnap({
      rev: 3,
      by: 'her',
      back: true,
      values: { items: [{ text: 'Water', done: false }, { text: 'Soil', done: false }, { text: 'Pot', done: false }] },
    });
    let getCalls = 0;
    let resolvePost;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 10,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) {
          getCalls += 1;
          return jsonRes(getCalls === 1 ? v1 : v3Her);
        }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          return new Promise((_, reject) => { resolvePost = () => reject(new Error('line broke')); });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.addItem('h_q7m2x9k4ta', 'items', 'Soil');
    store.toggle('h_q7m2x9k4ta', 'items', 1); // tick "Soil" while POST is in flight
    resolvePost();
    await d.settle(30);
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'must NOT clear uncertain [add Soil, tick Soil] when server only has unticked Soil');
    assert.equal(c.kind, 'uncertain');
    assert.ok(c.ops.some((o) => o.kind === 'tick' && o.text === 'Soil'));
    store.dispose();
  });

  // R2_PROBE2B: [tick Water, untick Water] drops on the wire; rev 3 has Water: false -> clears cleanly (not stuck uncertain forever)!
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }] } });
    const v3 = makeSnap({ rev: 3, by: 'her', back: true, values: { items: [{ text: 'Water', done: false }, { text: 'Pot', done: false }] } });
    let getCalls = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) {
          getCalls += 1;
          return jsonRes(getCalls === 1 ? v1 : v3);
        }
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') throw new Error('line broke');
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 0); // tick Water
    store.toggle('h_q7m2x9k4ta', 'items', 0); // untick Water
    clock.fireDebounce();
    await d.settle(30);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined, '[tick, untick] must not stay stuck uncertain when server already has Water: false');
    store.dispose();
  });
});

test('REVIEW-3 #3 (R2_PROBE3): mixed [tick, add] refused with bad_thing puts add back in box and keeps tick unsaved & repeatable', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const clock = fakeClock();
    const v1 = makeSnap({ rev: 1, values: { items: [{ text: 'Water', done: false }] } });
    let postCalls = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          postCalls += 1;
          const b = JSON.parse(init.body);
          if (postCalls === 1) return jsonRes({ event: 'error', code: 'bad_thing' }, 422);
          return jsonRes({ ...v1, rev: 2, by: 'him', back: true, values: b.set });
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    store.toggle('h_q7m2x9k4ta', 'items', 0); // tick Water (inside 250ms debounce)
    store.addItem('h_q7m2x9k4ta', 'items', 'Extra item'); // flushes mixed batch [tick Water, add Extra item]
    await d.settle(30);
    assert.equal(store.snapshot().inputs.h_q7m2x9k4ta?.items, 'Extra item', 'refused add restored to input box');
    const c = store.snapshot().conflicts.h_q7m2x9k4ta;
    assert.ok(c, 'his tick MUST stay visible as unsaved conflict instead of vanishing');
    assert.deepEqual(c.ops.map((o) => `${o.kind}:${o.text}`), ['tick:Water']);
    assert.equal(c.canRepeat, true, 'his tick is repeatable');
    // Make it again saves Water cleanly!
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    assert.equal(store.snapshot().conflicts.h_q7m2x9k4ta, undefined);
    assert.equal(store.snapshot().items.h_q7m2x9k4ta.values.items[0].done, true);
    store.dispose();
  });
});

test('REVIEW-3 Note 1: mixed ambiguous tick + repeatable add shows BOTH the repeatable op and the ambiguous explanation', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingHost } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    const clock = fakeClock();
    const v1 = makeSnap({
      rev: 1,
      values: { items: [{ text: 'Buy milk', done: false }, { text: 'Bread', done: false }, { text: 'Buy milk', done: false }] },
    });
    const v2Her = makeSnap({
      rev: 2,
      by: 'her',
      back: true,
      values: { items: [{ text: 'Bread', done: false }, { text: 'Buy milk', done: false }] },
    });
    let posts = 0;
    const store = new NovieThingsStore({
      ...clock,
      debounceMs: 250,
      pollMs: 60_000,
      fetch: async (url, init) => {
        if (url.startsWith('/api/novie-tab/thing?')) return jsonRes(v1);
        if (url === '/api/novie-tab/thing' && init?.method === 'POST') {
          posts += 1;
          return jsonRes({ changed: true, ...v2Her }, 409);
        }
        return jsonRes({}, 404);
      },
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const E = d.React.createElement;
    await d.mount(E(NovieThingHost, { store, side: true }));
    store.toggle('h_q7m2x9k4ta', 'items', 2); // second "Buy milk"
    store.addItem('h_q7m2x9k4ta', 'items', 'Eggs');
    await d.settle(30);
    // First repeat fails again with 409 (after Eggs is re-queued while "Buy milk" stays blocked ambiguous):
    store.repeatConflict('h_q7m2x9k4ta');
    await d.settle(30);
    const banner = d.q('[data-novie-thing-conflict]');
    assert.ok(banner, 'conflict banner shown');
    assert.ok(d.q('[data-novie-thing-repeat]'), 'Make it again shown for repeatable Eggs');
    assert.match(banner.textContent, /Eggs/, 'repeatable add op is still named in banner');
    assert.match(banner.textContent, /More than one item/i, 'ambiguous explanation also shown');
    store.dispose();
  });
});

test('UI: <bdi> isolates RTL thing text inside translated sentences (closed bar, removed line, conflict banner)', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { NovieThingsStore } = await d.ssr('/src/v2/data/novie-things.ts');
    const { NovieThingHost, NovieThingClosedNotice } = await d.ssr('/src/v2/surfaces/NovieThings.tsx');
    const clock = fakeClock();
    const rtlTitle = 'قائمة الشرفة';
    const rtlItem = 'شراء التربة';
    const v1 = makeSnap({
      rev: 2,
      by: 'her',
      back: true,
      look: { title: rtlTitle, parts: [{ kind: 'list', name: 'items' }] },
      values: { items: [{ text: rtlItem, done: false }] },
      last: { added: [], removed: [rtlItem], ticked: [], unticked: [] },
    });
    const store = new NovieThingsStore({
      ...clock,
      fetch: async () => jsonRes(v1),
    });
    store.openThing('h_q7m2x9k4ta');
    await d.settle(20);
    const E = d.React.createElement;
    await d.mount(E('div', null,
      E(NovieThingClosedNotice, { store }),
      E(NovieThingHost, { store, side: true }),
    ));
    await d.settle(20);
    const removedBdi = d.q('[data-novie-thing-removed] bdi');
    assert.ok(removedBdi && removedBdi.textContent.includes(rtlItem), 'removed item wrapped in <bdi>');
    // Now close it -> closed notice bar wraps title in <bdi>.
    store.syncStatus([]);
    await d.settle(20);
    const closedBdi = d.q('[data-novie-thing-closed] bdi');
    assert.ok(closedBdi && closedBdi.textContent === rtlTitle, 'closed bar title wrapped in <bdi>');
    store.dispose();
  });
});

