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
