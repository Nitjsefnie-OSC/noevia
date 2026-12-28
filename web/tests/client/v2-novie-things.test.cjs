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

test('case 8: last closed list disappears on the left when status.things becomes [] OR disappears (undefined)', async () => {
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

    // Re-populate, then status omits `things` (undefined): must ALSO remove the last closed list.
    store.syncStatus([{ thing: 'h_q7m2x9k4ta', rev: 1 }]);
    await d.settle(20);
    assert.deepEqual(store.snapshot().openIds, ['h_q7m2x9k4ta']);
    store.syncStatus(undefined);
    assert.deepEqual(store.snapshot().openIds, [], 'status.things omitted after being present removes last closed list');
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

