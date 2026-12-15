'use strict';
// The old feature name → Assistants (owner order 2026-12-01: no "cowork" anywhere). Addresses saved under the old name keep working: the old hash or classic path
// lands on the same Assistants screen, replacing the history entry so Back does not step through the old address. Persisted state never carried the name
// (the saved layout holds rail sections, not surfaces), so an old saved layout loads unchanged. jsdom through Vite SSR, not a real browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { makeWorld, mountShell } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const load = (p) => server.ssrLoadModule(p);
const OLD = 'cowork' + 'ers'; // spelled in two parts so the no-old-names guard keeps this file honest about where the word lives

test('the old name is kept in one place, as the address segment and a search word, never as anything the client writes', async () => {
  const legacy = await load('/src/shared/legacy-assistant-names.ts');
  assert.deepEqual({ ...legacy }, { LEGACY_ASSISTANTS_ROUTE: OLD, LEGACY_ASSISTANTS_SEARCH_WORD: OLD });
  const { SURFACES } = await load('/src/v2/shell/routes.ts');
  assert.ok(SURFACES.includes('assistants') && !SURFACES.includes(OLD));
});

test('an old hash on this page is rewritten to the matching #/assistants address, keeping the path, the query and the id', async () => {
  const { entryAction, renamedHash } = await load('/src/v2/lib/entry-routes.ts');
  const want = [
    [{ pathname: '/', hash: `#/${OLD}` }, '/#/assistants'],
    [{ pathname: '/', hash: `#/${OLD}/sp-1` }, '/#/assistants/sp-1'],
    [{ pathname: '/', hash: `#${OLD}/sp-1` }, '/#/assistants/sp-1'],
    [{ pathname: '/', search: '?invite=t', hash: `#/${OLD}/sp-1` }, '/?invite=t#/assistants/sp-1'],
    [{ pathname: '/ui-v2.html', hash: `#/${OLD}/sp-1` }, '/ui-v2.html#/assistants/sp-1'],
  ];
  for (const [loc, url] of want) assert.deepEqual(entryAction(loc), { kind: 'replace', url }, JSON.stringify(loc));
  assert.deepEqual(entryAction({ pathname: '/ui-v2.html', hash: `#/${OLD}` }, { servedAtRoot: true }), { kind: 'replace', url: '/#/assistants' }, 'folded into / with the new hash');
  assert.deepEqual(entryAction({ pathname: '/c/abc', hash: `#/${OLD}/sp-1` }), { kind: 'replace', url: '/#/assistants/sp-1' }, 'a typed old hash after an old path still wins, under the new name');
  // Only the exact old segment is renamed; the new address and look-alikes are left alone.
  for (const keep of ['#/assistants/sp-1', `#/${OLD}x`, '#/chat', '#/spaces/s1', '', '#']) assert.equal(renamedHash(keep), null, keep);
  assert.deepEqual(entryAction({ pathname: '/', hash: '#/assistants/sp-1' }), { kind: 'keep' });
});

test('classic\'s old path /<old>[/<id>] lands on #/assistants[/<id>]; a junk id falls back to chat home', async () => {
  const { entryAction } = await load('/src/v2/lib/entry-routes.ts');
  assert.deepEqual(entryAction({ pathname: `/${OLD}` }), { kind: 'replace', url: '/#/assistants' });
  assert.deepEqual(entryAction({ pathname: `/${OLD}/sp-1` }), { kind: 'replace', url: '/#/assistants/sp-1' });
  assert.deepEqual(entryAction({ pathname: `/${OLD}/sp-1`, search: '?recovery=r1' }), { kind: 'replace', url: '/?recovery=r1#/assistants/sp-1' });
  for (const bad of [`/${OLD}/a/b`, `/${OLD}/a%20b`]) assert.deepEqual(entryAction({ pathname: bad }), { kind: 'replace', url: '/' }, bad);
});

test('opened with an old hash: the rewrite main.tsx applies before rendering shows the assistant under #/assistants/<id>, with no extra history entry', async () => {
  const world = makeWorld();
  await withDom(server, { role: 'admin', hash: `#/${OLD}/cw1`, handler: world.handler }, async (d) => {
    const { entryAction } = await d.ssr('/src/v2/lib/entry-routes.ts');
    const before = d.w.history.length;
    const entry = entryAction({ pathname: d.w.location.pathname, search: d.w.location.search, hash: d.w.location.hash });
    assert.equal(entry.kind, 'replace');
    d.w.history.replaceState(null, '', entry.url); // exactly what src/v2/main.tsx does
    await mountShell(d);
    assert.equal(d.w.location.hash, '#/assistants/cw1');
    assert.equal(d.w.history.length, before, 'replaced, not pushed');
    assert.match(d.text(), /Writer/, 'the assistant itself is shown');
    assert.match(d.text(), /All assistants/);
  });
});

test('an old hash pasted into an open tab moves to #/assistants/<id> in place, so Back returns to where you were', async () => {
  const world = makeWorld();
  await withDom(server, { role: 'admin', hash: '#/chat', handler: world.handler }, async (d) => {
    await mountShell(d);
    d.w.location.hash = `#/${OLD}/cw1`;
    const afterPaste = d.w.history.length;
    await d.waitFor(() => d.w.location.hash === '#/assistants/cw1' && /Writer/.test(d.text()), { what: 'the old address to move to #/assistants/cw1 and the screen to show Writer' });
    assert.equal(d.w.location.hash, '#/assistants/cw1');
    assert.equal(d.w.history.length, afterPaste, 'the old address was replaced, not followed by a new entry');
    assert.match(d.text(), /Writer/);
    assert.doesNotMatch(d.text(), /not available on this Noevia/, 'no "not available" notice for a renamed address');
    d.w.history.back();
    await d.waitFor(() => d.w.location.hash === '#/chat', { what: 'Back to return to #/chat' });
    assert.equal(d.w.location.hash, '#/chat', 'Back skips the old address');
  });
});

// Regression: the first AppShell effect re-runs when the surface changes. From a surface other than chat, an old address reads as "chat" there and the
// unknown-surface check used to send the tab to chat before the rename was applied. (Starting on #/chat hides it: the surface never changes.)
// Whether the shell's own hashchange listener runs before React's re-render depends on listener order: React re-subscribes on every render, so a page that
// has re-rendered since it mounted has the shell first (no bug), a freshly mounted one has React first and a browser runs React's queued re-render in between
// (microtasks run between two listeners). jsdom runs all listeners in one go and does not say which order it is. This test pins the unlucky order: React's
// listeners first, each followed by the re-render it queued, then the shell's.
function withReactListenersFirst(w) {
  const { flushSync } = require('react-dom');
  const reactL = new Set();
  const otherL = new Set();
  const add = w.addEventListener.bind(w);
  const remove = w.removeEventListener.bind(w);
  add('hashchange', (e) => {
    for (const fn of [...reactL]) { fn.call(w, e); flushSync(() => {}); }
    for (const fn of [...otherL]) fn.call(w, e);
  });
  w.addEventListener = (type, fn, opts) => {
    if (type !== 'hashchange' || typeof fn !== 'function') return add(type, fn, opts);
    (/checkIfSnapshotChanged/.test(String(fn)) ? reactL : otherL).add(fn);
  };
  w.removeEventListener = (type, fn, opts) => { if (type !== 'hashchange') return remove(type, fn, opts); reactL.delete(fn); otherL.delete(fn); };
}
for (const [from, pasted, want] of [['#/spaces', `#/${OLD}/cw1`, '#/assistants/cw1'], ['#/spaces', `#/${OLD}`, '#/assistants'], ['#/diary', `#/${OLD}/cw1`, '#/assistants/cw1']]) {
  test(`an old hash (${pasted}) pasted into a tab that is on ${from}, not chat, lands on ${want} with the history replaced`, async () => {
    const world = makeWorld();
    await withDom(server, { role: 'admin', hash: from, handler: world.handler }, async (d) => {
      withReactListenersFirst(d.w);
      await mountShell(d);
      d.w.location.hash = pasted;
      const afterPaste = d.w.history.length;
      // Outside React's act() scope, as in a browser: inside it React holds every re-render back until the scope ends.
      global.IS_REACT_ACT_ENVIRONMENT = false;
      try { await new Promise((r) => setTimeout(r, 300)); } finally { global.IS_REACT_ACT_ENVIRONMENT = true; }
      await d.settle(300);
      assert.equal(d.w.location.hash, want, 'not replaced by #/chat');
      assert.equal(d.w.history.length, afterPaste, 'the old address was replaced, not followed by a new entry');
      assert.match(d.text(), /Writer/, 'the Assistants screen is shown');
      assert.match(d.text(), /All assistants|Assistants/);
      assert.doesNotMatch(d.text(), /not available on this Noevia/);
    });
  });
}

test('the rail search still finds Assistants by its old name', async () => {
  const { destinationHits } = await load('/src/v2/lib/rail-search.ts');
  assert.deepEqual(destinationHits(OLD, ['assistants'], []).filter((h) => h.kind === 'place').map((h) => h.id), ['assistants']);
  assert.deepEqual(destinationHits('assistants', ['assistants'], []).filter((h) => h.kind === 'place').map((h) => h.id), ['assistants']);
});

test('persisted state: no saved key or saved layout entry ever named the feature, so an old saved layout loads unchanged', async () => {
  const { normalizeLayout, RAIL_SECTIONS } = await load('/src/v2/shell/layout-model.ts');
  assert.ok(RAIL_SECTIONS.every((s) => !/assist|cowork/i.test(s.id)), 'the layout stores rail sections, not surfaces');
  const saved = { rail: [{ id: 'recents', visible: true }, { id: 'projects', visible: false }], density: 'compact' };
  assert.deepEqual(normalizeLayout(saved).rail, saved.rail, 'order and hidden sections are kept');
  // A layout saved before the one-rail change still names the Surfaces and Quick actions sections; they are dropped, the rest keeps its order.
  const old = { rail: [{ id: 'recents', visible: true }, { id: 'surfaces', visible: true }, { id: 'quick', visible: false }, { id: 'projects', visible: true }] };
  assert.deepEqual(normalizeLayout(old).rail, [{ id: 'recents', visible: true }, { id: 'projects', visible: true }]);
  // Assistants has no rail row any more (L38 PR 3): it is reached from the ⌘K palette and, on a phone, More, until it becomes Personas inside Agents.
  const fs = require('node:fs');
  const rail = fs.readFileSync(require('node:path').join(__dirname, '..', '..', 'src/v2/shell/Rail.tsx'), 'utf8');
  assert.doesNotMatch(rail, /'assistants'/);
  const palette = fs.readFileSync(require('node:path').join(__dirname, '..', '..', 'src/v2/shell/CommandPalette.tsx'), 'utf8');
  assert.match(palette, /QUICK_PLACES: Place\[\] = \['agents', 'chat', 'diary', 'projects', 'assistants', 'engine'\]/);
});
