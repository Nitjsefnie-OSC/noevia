'use strict';
// Parity group "Spaces" (docs/qa/v2-parity-matrix-2026-11-29.md H1): the page opens by link only (the sidebar offers no entry; owner, 2026-12-08), only where the server has the routes (a 404 sends nothing more),
// the library (create, rename, delete with the consequence said), a Space's pages (search, new page), and the page editor (autosave, a refused write that is
// never overwritten silently, a failed save that keeps the text, delete). Rendered in jsdom through Vite's SSR pipeline against a small in-memory server
// (tests/client/v2-spaces-world.cjs). jsdom is not a real browser: layout and real focus are checked in real Chrome (scratch-v2-qa/sonnet-g11).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { makeWorld, mountShell } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const railNames = (d) => d.qa('nav[data-rail-mode] button').map((b) => (b.getAttribute('aria-label') || b.textContent).trim());
const opts = (world, over = {}) => ({ role: 'admin', hash: '#/spaces', handler: world.handler, ...over });
const labelled = (d, label) => d.q(`[aria-label="${label}"]`);
const spaceCalls = (world) => world.calls.filter((c) => c.url.startsWith('/api/spaces'));
// No sidebar entry leads here: arrive as a bookmark or a typed address would.
const openByLink = async (d) => { await d.act(async () => { d.w.location.hash = '#/spaces'; }); await d.settle(200); };

test('Spaces opens only where the server has the routes; a server without them is asked once and then left alone', async () => {
  // Absent: 404, a failing server, and a 200 that is not the list (a host that answers every path with the app page).
  for (const [name, mutate] of [['404', (w) => { w.spacesOn = false; w.assistantsOn = false; }], ['500', (w) => { w.handler = (rel, m, b) => (rel === '/api/workspace' ? w.workspace : rel.startsWith('/api/spaces') || rel.startsWith('/api/specialists') ? new Response('boom', { status: 500 }) : undefined); }], ['not a list', (w) => { const h = w.handler; w.handler = (rel, m, b) => (rel === '/api/spaces' || rel === '/api/specialists' ? { hello: 'page' } : h(rel, m, b)); }]]) {
    const world = makeWorld();
    mutate(world);
    await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
      await mountShell(d);
      assert.deepEqual(railNames(d).filter((n) => /Spaces|Assistants/.test(n)), [], `${name}: no rail entry`);
      assert.equal(d.w.location.hash, '#/chat', `${name}: a deep link falls back to chat home`);
      assert.match(d.text(), /Spaces are not available on this Noevia/, `${name}: and says why in one line`);
      const touched = d.requests.filter((r) => /^\/api\/(spaces|specialists)/.test(r.url));
      assert.deepEqual(touched.map((r) => `${r.method} ${r.url}`).sort(), ['GET /api/spaces', 'GET /api/specialists'], `${name}: only the two probes, nothing else`);
    });
  }
});

test('where the routes exist the rail offers neither Assistants nor Spaces (Assistants is in the search palette), a link opens Spaces for a member too, and nothing is read until then', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { role: 'member', hash: '#/chat' }), async (d) => {
    await mountShell(d);
    assert.ok(!railNames(d).includes('Assistants'), 'no Assistants row in the one rail (L38 PR 3); the search palette lists it');
    assert.ok(!railNames(d).includes('Spaces'), 'no Spaces entry');
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/spaces') && r.url !== '/api/spaces'), [], 'no Space or page was read yet');
    assert.equal(d.requests.filter((r) => r.url === '/api/spaces').length, 1, 'the probe is the only Spaces request');
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin')), [], 'a member uses it as a member');
    await openByLink(d);
    assert.equal(d.w.location.hash, '#/spaces');
    assert.match(d.text(), /Folders of pages that you and your assistants can write in/);
    assert.match(d.text(), /Notes/);
    assert.match(d.text(), /Recipes/);
  });
});

test('create: a name is needed and counted, the new Space opens, and the list now has it', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    await d.click(d.byText('button', 'New Space'));
    const dialog = d.q('[role=dialog]');
    assert.ok(dialog, 'the name dialog opens');
    await d.click(d.byText('[role=dialog] button', 'Create Space'));
    assert.match(d.q('[role=dialog]').textContent, /Give the Space a name\./);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'POST').length, 0, 'an empty name sends nothing');
    await d.setValue(d.q('[role=dialog] input'), 'x'.repeat(81));
    assert.match(d.q('[role=dialog]').textContent, /81 of 80/, 'the limit is shown as a count');
    await d.click(d.byText('[role=dialog] button', 'Create Space'));
    assert.match(d.q('[role=dialog]').textContent, /at most 80 characters/);
    await d.setValue(d.q('[role=dialog] input'), '  Garden  ');
    await d.click(d.byText('[role=dialog] button', 'Create Space'));
    await d.settle(200);
    const post = spaceCalls(world).find((c) => c.method === 'POST');
    assert.deepEqual(post.body, { name: 'Garden' }, 'trimmed, nothing else sent');
    assert.match(d.w.location.hash, /^#\/spaces\/sp10\d$/, 'the new Space opens');
    assert.match(d.q('h1').textContent, /Garden/);
    assert.match(d.text(), /No pages yet/, 'with a plain empty state');
  });
});

test('a refused create says it in a fixed sentence; the server text and the route are never shown', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    world.failNext = 'space-limit';
    await d.click(d.byText('button', 'New Space'));
    await d.setValue(d.q('[role=dialog] input'), 'One more');
    await d.click(d.byText('[role=dialog] button', 'Create Space'));
    await d.settle(100);
    assert.match(d.q('[role=dialog]').textContent, /most Spaces an account can have/);
    assert.doesNotMatch(d.text(), /limit"|space_limit|\/api\//);
  });
});

test('rename keeps the old list on a stale revision: it reloads, says so, and nothing is lost', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    await d.click(labelled(d, 'Rename Recipes'));
    await d.setValue(d.q('[role=dialog] input'), 'Cooking');
    world.revision += 5; // another tab changed the list
    await d.click(d.byText('[role=dialog] button', 'Save name'));
    await d.settle(150);
    assert.match(d.q('[role=dialog]').textContent, /changed somewhere else/);
    assert.equal(world.spaces.find((s) => s.id === 'sp2').name, 'Recipes', 'not renamed');
    // Try again on the fresh list.
    await d.click(d.byText('[role=dialog] button', 'Save name'));
    await d.settle(200);
    assert.equal(world.spaces.find((s) => s.id === 'sp2').name, 'Cooking');
    assert.match(d.text(), /Cooking/);
  });
});

test('delete says what is lost: an empty Space is plain, one with pages names the pages and sends withPages only after the confirm', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    await d.click(labelled(d, 'Delete Notes'));
    await d.settle(100);
    const ask = d.q('[role=alertdialog]');
    assert.match(ask.textContent, /Delete “Notes”\?/);
    assert.match(ask.textContent, /still has pages\. Deleting it deletes them too, and that cannot be undone/);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'DELETE').length, 0, 'nothing is sent before the confirm');
    await d.click(d.byText('[role=alertdialog] button', 'Cancel'));
    assert.equal(world.spaces.length, 2);
    await d.click(labelled(d, 'Delete Recipes'));
    await d.settle(100);
    assert.match(d.q('[role=alertdialog]').textContent, /This Space has no pages\. It will be deleted\./);
    await d.click(d.byText('[role=alertdialog] button', 'Delete Space'));
    await d.settle(200);
    const del = spaceCalls(world).find((c) => c.method === 'DELETE');
    assert.deepEqual(del.body, { revision: 1 }, 'no withPages for an empty Space');
    assert.deepEqual(world.spaces.map((s) => s.name), ['Notes']);
    await d.click(labelled(d, 'Delete Notes'));
    await d.settle(100);
    await d.click(d.byText('[role=alertdialog] button', 'Delete Space'));
    await d.settle(200);
    const second = spaceCalls(world).filter((c) => c.method === 'DELETE')[1];
    assert.equal(second.body.withPages, true);
    assert.match(d.text(), /No Spaces yet/, 'an empty library says so in plain words');
  });
});

test('a failed Spaces read leaves the app usable and offers Try again', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/chat' }), async (d) => {
    await mountShell(d);
    // The probe is the list route itself, so a server that fails it is "absent" (tested above); here the later read fails after the probe succeeded.
    world.failList = 'spaces';
    await openByLink(d);
    assert.match(d.q('main [role=alert]').textContent, /Spaces could not be loaded/);
    assert.doesNotMatch(d.text(), /boom|\/api\/|500/);
    assert.ok(d.q('nav[data-rail-mode]'), 'the rail is still there');
    world.failList = null;
    await d.click(d.byText('main button', 'Try again'));
    await d.settle(150);
    assert.match(d.text(), /Recipes/, 'it recovers');
  });
});

test('a Space\'s pages: list, search is debounced to one request, a long query sends nothing, new page opens the editor', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1' }), async (d) => {
    await mountShell(d);
    assert.match(d.q('h1').textContent, /Notes/);
    assert.match(d.text(), /Weekly sync/);
    assert.match(d.text(), /Written by an assistant/, 'a page an assistant wrote is marked');
    assert.match(d.text(), /Pages · 2 pages/);
    const before = spaceCalls(world).filter((c) => c.url.includes('/pages?')).length;
    const box = labelled(d, 'Search pages');
    for (const t of ['w', 'we', 'wee', 'week']) await d.setValue(box, t);
    await d.settle(450);
    const searches = spaceCalls(world).filter((c) => c.url.includes('q=')).map((c) => c.url);
    assert.equal(searches.length, 1, `typing four letters sends one request, not four (${searches.length})`);
    assert.match(searches[0], /q=week/);
    assert.match(d.text(), /Weekly sync/);
    await d.setValue(box, 'zzz');
    await d.settle(450);
    assert.match(d.text(), /No matching pages/);
    assert.match(d.text(), /Nothing in this Space matches “zzz”/);
    const calls = spaceCalls(world).length;
    await d.setValue(box, 'q'.repeat(201));
    await d.settle(450);
    assert.match(d.text(), /Search for at most 200 characters/);
    assert.equal(spaceCalls(world).length, calls, 'an over-long query is never sent');
    assert.ok(before >= 1);
    await d.setValue(box, '');
    await d.settle(450);
    await d.click(d.byText('main button', 'New page'));
    await d.settle(250);
    const made = spaceCalls(world).find((c) => c.method === 'POST' && c.url.endsWith('/pages'));
    assert.deepEqual(made.body, { title: 'Untitled page', content: '' });
    assert.match(d.w.location.hash, /^#\/spaces\/sp1\/pg10\d$/);
    assert.equal(d.w.document.activeElement.id, 'space-page-title', 'a page just made opens with the title field focused');
  });
});

test('opening a Space or a page does not read the Space list again, and nothing is read on a timer', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    const lists = () => world.calls.filter((c) => c.url === '/api/spaces' && c.method === 'GET').length;
    const first = lists(); // the probe, plus the one read the screen makes when it opens
    await d.click(labelled(d, 'Open Notes'));
    await d.settle(100);
    assert.match(d.q('h1').textContent, /Notes/);
    await d.settle(2200);
    assert.equal(lists(), first, 'no more reads: not on opening a Space, not on a timer');
  });
});

test('the editor saves by itself, shows what it is doing, and keeps the version it is based on', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    const badge = () => d.q('[data-save-state]').textContent.trim();
    assert.equal(badge(), 'Saved');
    await d.setValue(d.q('textarea'), 'First line. And a second.');
    assert.equal(badge(), 'Unsaved changes');
    assert.equal(world.pages.sp1[0].content, 'First line.', 'nothing is sent while typing');
    await d.settle(1800);
    assert.equal(badge(), 'Saved');
    assert.equal(world.pages.sp1[0].content, 'First line. And a second.');
    const put = spaceCalls(world).filter((c) => c.method === 'PUT');
    assert.equal(put.length, 1, 'one save for the burst');
    assert.deepEqual(put[0].body, { title: 'Weekly sync', content: 'First line. And a second.', version: 'v1' });
    const afterFirst = world.pages.sp1[0].version;
    await d.setValue(d.q('textarea'), 'Again.');
    await d.settle(1800);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT')[1].body.version, afterFirst, 'the second save is based on the first save\'s version');
    assert.equal(world.pages.sp1[0].content, 'Again.');
  });
});

test('a page changed somewhere else is never overwritten silently: the person chooses Keep mine or the newer one', async () => {
  // Keep mine
  let world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    // Another tab saves while this one is open.
    world.counter += 1; world.pages.sp1[0].content = 'Their text.'; world.pages.sp1[0].version = `v${world.counter}`;
    await d.setValue(d.q('textarea'), 'My text.');
    await d.settle(1800);
    const alert = d.q('main [role=alert]');
    assert.match(alert.textContent, /This page changed somewhere else/);
    assert.match(alert.textContent, /Your unsaved changes are still here/);
    assert.match(alert.textContent, /Nothing is replaced until you choose/);
    assert.equal(d.q('[data-save-state]').textContent.trim(), 'Needs your decision');
    assert.equal(world.pages.sp1[0].content, 'Their text.', 'the newer text is still on the server');
    assert.equal(d.q('textarea').value, 'My text.', 'and mine is still in the box');
    await d.settle(1800);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT').length, 1, 'no automatic second try');
    const theirs = world.pages.sp1[0].version;
    await d.click(d.byText('main button', 'Keep mine: replace the newer version'));
    await d.settle(250);
    assert.equal(world.pages.sp1[0].content, 'My text.');
    assert.equal(d.q('[data-save-state]').textContent.trim(), 'Saved');
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT')[1].body.version, theirs, 'the second write is based on the version that is there now');
  });
  // The newer one
  world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    world.counter += 1; world.pages.sp1[0].content = 'Their text.'; world.pages.sp1[0].version = `v${world.counter}`;
    await d.setValue(d.q('textarea'), 'My text.');
    await d.settle(1800);
    await d.click(d.byText('main button', 'Use the newer one: discard my changes here'));
    await d.settle(250);
    assert.equal(d.q('textarea').value, 'Their text.');
    assert.equal(world.pages.sp1[0].content, 'Their text.');
    assert.equal(d.q('main [role=alert]'), null, 'the banner is gone');
  });
});

test('unsaved text kept on this device comes back, and meeting a newer server page it is a conflict from the start', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    // A draft from an earlier visit, based on version v0 (the page has moved on to v1).
    d.w.localStorage.setItem('noevia:space-page-draft:sp1:pg1', JSON.stringify({ title: 'Weekly sync', content: 'Typed while offline.', baseVersion: 'v0', savedAt: Date.now() }));
    await mountShell(d);
    assert.match(d.text(), /Unsaved changes from this device were restored/);
    assert.equal(d.q('textarea').value, 'Typed while offline.');
    assert.match(d.q('main [role=alert]').textContent, /changed somewhere else/);
    assert.equal(world.pages.sp1[0].content, 'First line.', 'nothing was written over the server page');
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT').length, 0);
  });
});

test('a failed save keeps the text, says so in fixed words (no route, no server text) and Try saving again works', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    world.failNext = 'save';
    await d.setValue(d.q('textarea'), 'Precious words.');
    await d.settle(1800);
    const alert = d.q('main [role=alert]');
    assert.match(alert.textContent, /The page could not be saved\. Your text is kept on this device\./);
    assert.doesNotMatch(d.text(), /\/api\/|failed: 500|boom/);
    assert.equal(d.q('[data-save-state]').textContent.trim(), 'Not saved');
    assert.equal(d.q('textarea').value, 'Precious words.');
    assert.equal(JSON.parse(d.w.localStorage.getItem('noevia:space-page-draft:sp1:pg1')).content, 'Precious words.', 'a copy is on the device');
    await d.settle(1800);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT').length, 1, 'it does not hammer the server on its own');
    await d.click(d.byText('main button', 'Try saving again'));
    await d.settle(250);
    assert.equal(world.pages.sp1[0].content, 'Precious words.');
    assert.equal(d.q('[data-save-state]').textContent.trim(), 'Saved');
    assert.equal(d.w.localStorage.getItem('noevia:space-page-draft:sp1:pg1'), null, 'the device copy is cleared once saved');
  });
});

test('a page with an empty title is not sent; the text stays and the reason is plain', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    await d.setValue(d.q('#space-page-title'), '   ');
    await d.settle(1800);
    assert.match(d.q('main [role=alert]').textContent, /Give the page a title to save it\. Your text is still here\./);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'PUT').length, 0);
  });
});

test('delete a page: confirmed with its title and "for good"; a page that is gone shows a plain message', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg1' }), async (d) => {
    await mountShell(d);
    await d.click(d.byText('main button', 'Delete page'));
    assert.match(d.q('[role=alertdialog]').textContent, /Delete “Weekly sync”\?/);
    assert.match(d.q('[role=alertdialog]').textContent, /deleted for good/);
    assert.equal(spaceCalls(world).filter((c) => c.method === 'DELETE').length, 0);
    await d.click(d.byText('[role=alertdialog] button', 'Delete page'));
    await d.settle(200);
    assert.equal(world.pages.sp1.length, 1);
    assert.equal(d.w.location.hash, '#/spaces/sp1', 'back to the Space');
  });
  await withDom(server, opts(world, { hash: '#/spaces/sp1/nope' }), async (d) => {
    await mountShell(d);
    assert.match(d.text(), /This page is not available/);
    assert.ok(d.byText('main button', 'Back to Notes'));
  });
  world.failNext = 'page-read';
  await withDom(server, opts(world, { hash: '#/spaces/sp1/pg2' }), async (d) => {
    await mountShell(d);
    assert.match(d.q('main [role=alert]').textContent, /The page could not be loaded/);
    assert.doesNotMatch(d.text(), /boom|\/api\//);
    await d.click(d.byText('main button', 'Try again'));
    await d.settle(150);
    assert.match(d.q('#space-page-title').value, /Written by the writer/);
  });
});

test('an address for a Space that is not there says so and leads back to the library', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/spaces/gone' }), async (d) => {
    await mountShell(d);
    assert.match(d.text(), /This Space is not available/);
    await d.click(d.byText('main button', 'All Spaces'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/spaces');
  });
});

test('source rules: the new Spaces and Assistants files hold no route, no server message text, no admin call, and import only the classic pure modules listed', () => {
  const dir = path.join(__dirname, '..', '..', 'src', 'v2');
  const files = ['surfaces/Spaces.tsx', 'surfaces/SpacePageEditor.tsx', 'surfaces/space-parts.tsx', 'surfaces/Assistants.tsx', 'surfaces/AssistantForm.tsx', 'surfaces/AssistantMark.tsx', 'data/spaces-data.ts', 'data/areas.tsx', 'lib/spaces-model.ts', 'lib/assistants-model.ts'];
  const classic = new Set();
  for (const f of files) {
    const src = fs.readFileSync(path.join(dir, f), 'utf8');
    const code = src.split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*)/.test(l)).join('\n');
    if (f !== 'data/areas.tsx') assert.doesNotMatch(code, /['"`]\/api\//, `${f} names no route`); // the probe itself names the two list routes, as classic's gate does
    assert.doesNotMatch(code, /\/api\/admin/, `${f} makes no admin call`);
    assert.doesNotMatch(code, /e\.message\}|\.message\)|plainError\(/, `${f} never shows server message text`);
    assert.doesNotMatch(code, /setInterval|refetchInterval/, `${f} does not poll`);
    for (const m of src.matchAll(/from '(\.\.\/\.\.\/[^']+)'/g)) classic.add(m[1].replace('../../', 'src/'));
  }
  const allowed = ['src/shared/spaces-api', 'src/shared/specialists-api', 'src/shared/spaces-limits', 'src/shared/spaces-format', 'src/shared/page-autosave', 'src/shared/page-drafts', 'src/shared/assistant-form', 'src/shared/area-gate', 'src/shared/api', 'src/shared/types', 'src/shared/markdown-preview', 'src/shared/toolbox-copy', 'src/shared/i18n'];
  assert.deepEqual([...classic].filter((m) => !allowed.includes(m)), [], 'only the listed classic modules are imported');
});

test('the rail search offers no Spaces: no place, no Space names, no pages, and it reads nothing from them', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/chat' }), async (d) => {
    await mountShell(d);
    await d.click(d.q('button[aria-label="Search chats"]'));
    await d.settle(50);
    const box = d.q('input[aria-label^="Search chats by title"]');
    for (const text of ['spaces', 'recip', 'week']) {
      await d.setValue(box, text);
      await d.settle(700);
      assert.equal(d.q('[role=group][aria-label="Spaces"]'), null, `${text}: no Spaces group`);
      assert.deepEqual(d.qa('section[aria-label="All chats"] [role=group] button').map((b) => b.textContent.trim()).filter((n) => /Spaces|Recipes|Weekly sync/.test(n)), [], `${text}: no Space or page result`);
    }
    assert.deepEqual(world.calls.filter((c) => c.url.startsWith('/api/spaces')).map((c) => c.url), ['/api/spaces'], 'only the probe');
  });
});
