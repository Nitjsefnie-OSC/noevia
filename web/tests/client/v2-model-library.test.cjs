'use strict';
// The Models page's library (S: model library tree): every model in the models folder in sections by type and specialty, counts, search and filters, state badges and
// locations (held and archived included), a real error state, an unreachable folder named, and a read on open, on focus and on request. jsdom through the
// shared harness (v2-dom-harness.cjs; no layout or colour). Synthetic names only; the UI writes no model names of its own.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GB = 1073741824;
const mk = (name, folder, state, extra = {}) => ({ name, path: `${folder}/${name}`, folder, sizeBytes: Math.round((extra.gb ?? 4) * GB), quant: extra.quant === undefined ? 'Q4_K_M' : extra.quant, location: extra.location || 'local', state, held: !!extra.held, onArchive: !!extra.onArchive, iniSection: null, files: 1, modifiedAt: 1 });
const TREE = (over = {}) => ({
  generatedAt: Date.now(), stale: false,
  sources: [{ id: 'local', ok: true, error: null, models: 5 }, { id: 'archive', ok: true, error: null, models: 3 }],
  types: [
    { typeId: 'language-models', type: 'Language models', specialties: [
      { specialtyId: 'general', specialty: 'General', models: [mk('alpha-chat', 'models', 'loaded'), mk('beta-chat', 'models', 'ready'), mk('gamma-old', 'llm', 'archived', { location: 'archive' })] },
      { specialtyId: 'code', specialty: 'Code', models: [mk('delta-coder', 'models', 'ready')] },
    ] },
    { typeId: 'embeddings', type: 'embeddings', specialties: [{ specialtyId: 'general', specialty: 'General', models: [mk('epsilon-embed', 'library/held-models', 'ready', { held: true, quant: null })] }] },
    { typeId: 'audio', type: 'audio', specialties: [{ specialtyId: 'tts', specialty: 'tts', models: [mk('zeta-voice', 'specialists/audio/tts', 'archived', { location: 'archive' }), mk('eta-voice', 'specialists/audio/tts', 'archived', { location: 'archive' })] }] },
  ],
  ...over,
});

function world({ tree = TREE(), status = 200, role = 'admin' } = {}) {
  const st = { tree, status, reads: 0, handler: null };
  st.handler = (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/model-library') { st.reads++; return st.status === 200 ? json(st.tree) : st.status === 404 ? undefined : json({ error: 'boom' }, st.status); }
    if (p === '/api/models/installed') return json([]);
    return undefined;
  };
  return st;
}
async function mountPane(d, { admin = true } = {}) {
  const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
  clearRequestCache();
  const { AiModels } = await d.ssr('/src/v2/surfaces/AiModels.tsx');
  await d.mount(d.React.createElement(AiModels, { admin, catalogOn: false, machine: 'Test box' }));
  await d.settle(200);
}
const sections = (d) => d.qa('[data-library-type]');
const models = (d) => d.qa('[data-library-model]');

test('parseLibrary: keeps what the server named, skips what has no name, reads an unknown state as unknown, and refuses an answer that is not a tree', async () => {
  const { parseLibrary, countLibrary } = await server.ssrLoadModule('/src/v2/data/model-library.ts');
  const lib = parseLibrary({ types: [
    { type: 'Odd Folder', specialties: [{ specialty: 'Mixed Bag', models: [{ name: 'one', state: 'ready' }, { path: 'no-name' }, { name: 'two', state: 'mystery' }, null, { name: 'three', state: 'archived' }] }] },
    { specialties: [] }, null,
  ] });
  assert.equal(lib.types.length, 1, 'a type with no name is skipped');
  assert.equal(lib.types[0].id, 'odd-folder', 'the id falls back to a slug of the name');
  assert.equal(lib.types[0].specialties[0].id, 'mixed-bag');
  assert.deepEqual(lib.types[0].specialties[0].models.map((m) => [m.name, m.state, m.location]), [['one', 'ready', 'local'], ['two', 'unknown', 'local'], ['three', 'archived', 'archive']]);
  assert.equal(countLibrary(lib), 3);
  for (const bad of [null, 'x', [], {}, { types: 'nope' }]) assert.throws(() => parseLibrary(bad), /not a tree/);
});

test('filterLibrary: every word must match, the state and place filters narrow, and empty groups go', async () => {
  const { parseLibrary, filterLibrary, countLibrary, NO_FILTER } = await server.ssrLoadModule('/src/v2/data/model-library.ts');
  const lib = parseLibrary(TREE());
  assert.equal(countLibrary(lib), 7);
  assert.equal(filterLibrary(lib, NO_FILTER), lib, 'no filter returns the tree itself');
  assert.deepEqual(filterLibrary(lib, { ...NO_FILTER, q: 'chat' }).types.map((t) => t.id), ['language-models']);
  assert.equal(countLibrary(filterLibrary(lib, { ...NO_FILTER, q: 'voice tts' })), 2, 'words match across name and specialty');
  assert.equal(countLibrary(filterLibrary(lib, { ...NO_FILTER, q: 'audio' })), 2, 'the type name is searched too');
  assert.equal(countLibrary(filterLibrary(lib, { ...NO_FILTER, state: 'archived' })), 3);
  assert.equal(countLibrary(filterLibrary(lib, { ...NO_FILTER, where: 'archive', q: 'gamma' })), 1);
  assert.equal(countLibrary(filterLibrary(lib, { ...NO_FILTER, state: 'loaded', where: 'archive' })), 0);
  assert.deepEqual(filterLibrary(lib, { ...NO_FILTER, q: 'nothing-like-this' }).types, []);
});

test('the Library tab opens first for an administrator: a section per type with its count, a section per specialty, and every model, held and archived ones too', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    assert.equal(d.q('[data-models-view="library"]').getAttribute('aria-pressed'), 'true', 'it opens on the library');
    assert.match(d.q('[data-models-view="library"]').textContent, /Library \(7\)/, 'the tab carries the total');
    assert.deepEqual(sections(d).map((s) => s.getAttribute('data-library-type')), ['language-models', 'embeddings', 'audio']);
    assert.deepEqual(sections(d).map((s) => s.querySelector('[data-library-count]').textContent), ['4', '1', '2'], 'a count on every section');
    const lm = sections(d)[0];
    assert.deepEqual([...lm.querySelectorAll('[data-library-specialty]')].map((x) => x.getAttribute('data-library-specialty')), ['general', 'code']);
    assert.match(lm.querySelector('h3').textContent, /Language models/);
    assert.match(sections(d)[2].querySelector('h3').textContent, /^Audio\d/, 'a type the app knows is named in the language, not by the folder');
    assert.equal(models(d).length, 7, 'every model is listed');
    const row = (name) => d.q(`[data-library-model$="/${name}"]`);
    assert.equal(row('alpha-chat').querySelector('[data-state-badge]').textContent, 'Loaded');
    assert.equal(row('beta-chat').querySelector('[data-state-badge]').textContent, 'Ready');
    assert.equal(row('gamma-old').querySelector('[data-state-badge]').textContent, 'Archived');
    assert.match(row('gamma-old').querySelector('[data-library-where]').textContent, /^In the archive: llm$/);
    assert.match(row('alpha-chat').querySelector('[data-library-where]').textContent, /^On this machine: models$/);
    assert.ok(row('epsilon-embed').querySelector('[data-held-badge]'), 'a held model says so');
    assert.match(row('alpha-chat').textContent, /Q4_K_M/);
    assert.match(row('alpha-chat').textContent, /\d(?:[.,]\d)?\s?(?:GB|GiB)/, 'a size');
    assert.match(d.q('[data-library-summary]').textContent, /7 in the library/);
    assert.equal(d.qa('[data-model-library] button').filter((x) => /delete|unload|remove/i.test(x.textContent)).length, 0, 'the library lists; it changes nothing');
  });
});

test('a section collapses and opens again with the keyboard-reachable header; its count stays', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    const head = () => sections(d)[0].querySelector('[data-library-toggle]');
    assert.equal(head().tagName, 'BUTTON');
    assert.equal(head().getAttribute('aria-expanded'), 'true');
    assert.match(head().getAttribute('aria-label'), /^Language models: 4$/);
    await d.click(head());
    assert.equal(head().getAttribute('aria-expanded'), 'false');
    assert.equal(sections(d)[0].querySelectorAll('[data-library-model]').length, 0, 'collapsed: its models are hidden');
    assert.equal(sections(d)[0].querySelector('[data-library-count]').textContent, '4', 'and the count is still there');
    assert.equal(models(d).length, 3);
    await d.click(head());
    assert.equal(models(d).length, 7);
  });
});

test('search narrows the sections (and opens a collapsed one), the state and place filters narrow, and "no match" has a way out', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    await d.click(sections(d)[0].querySelector('[data-library-toggle]'));
    await d.setValue(d.q('[data-library-search]'), 'coder');
    assert.deepEqual(models(d).map((m) => m.getAttribute('data-library-model')), ['models/delta-coder'], 'the match shows although its section was collapsed');
    assert.match(d.q('[data-library-summary]').textContent, /1 of 7/);
    await d.setValue(d.q('[data-library-search]'), '');
    const pick = async (sel, value) => { const el = d.q(sel); await d.act(async () => { Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value); el.dispatchEvent(new d.w.Event('change', { bubbles: true })); }); };
    await pick('[data-library-state]', 'archived');
    assert.equal(models(d).length, 3);
    assert.ok(models(d).every((m) => m.getAttribute('data-state') === 'archived'));
    await pick('[data-library-where-filter]', 'local');
    assert.ok(d.q('[data-library-no-match]'), 'archived and on this machine: nothing');
    await d.click(d.q('[data-library-no-match] button'));
    assert.equal(models(d).length, 3, 'clearing brings everything back (the section I collapsed stays collapsed)');
    await d.click(sections(d)[0].querySelector('[data-library-toggle]'));
    assert.equal(models(d).length, 7);
  });
});

test('an unreachable folder is named, so a short list is not mistaken for the whole library', async () => {
  const tree = TREE({ sources: [{ id: 'local', ok: true, error: null, models: 4 }, { id: 'archive', ok: false, error: 'unreachable', models: null }] });
  tree.types = tree.types.slice(0, 2);
  tree.types[0].specialties[0].models.pop();
  const st = world({ tree });
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    const note = d.q('[data-library-source-down]');
    assert.ok(note, 'a note for the archive');
    assert.match(note.textContent, /Archive cannot be reached, so some models may be missing\./);
    assert.equal(note.getAttribute('role'), 'alert');
  });
});

test('a failed read is an error with a way to retry, never an empty-looking list; a server without the route shows no Library tab at all', async () => {
  const bad = world({ status: 500 });
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: bad.handler }, async (d) => {
    await mountPane(d);
    assert.ok(d.q('[data-models-view="library"]'), 'the tab is there so the failure is seen');
    assert.match(d.q('[data-library-error]').textContent, /could not be read/);
    assert.equal(d.q('[data-model-library]'), null, 'no list');
    bad.status = 200;
    await d.click(d.q('[data-library-error] button'));
    await d.settle(200);
    assert.equal(models(d).length, 7, 'retry reads it again');
  });
  const none = world({ status: 404 });
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: none.handler }, async (d) => {
    await mountPane(d);
    assert.equal(d.q('[data-models-view="library"]'), null, 'a 404 means the route is not there: no tab, no error');
    assert.equal(d.q('[data-library-error]'), null);
    assert.ok(d.q('[data-models-view="installed"]'), 'the installed list is still there');
  });
});

test('a member never asks for the library and never sees it', async () => {
  const st = world();
  await withDom(server, { role: 'member', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d, { admin: false });
    assert.equal(st.reads, 0, 'no request');
    assert.equal(d.q('[data-models-view="library"]'), null);
  });
});

test('it stays up to date: a read on open, one when the page gets focus again (not more often than every few seconds), and one on the Refresh button', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    assert.equal(st.reads, 1, 'one read on open');
    d.w.dispatchEvent(new d.w.Event('focus'));
    await d.settle(100);
    assert.equal(st.reads, 1, 'a focus right after a read does not read again');
    const realNow = Date.now;
    Date.now = () => realNow() + 6000;
    try {
      st.tree = TREE(); st.tree.types[0].specialties[0].models.push(mk('new-arrival', 'models', 'ready'));
      d.w.dispatchEvent(new d.w.Event('focus'));
      await d.waitFor(() => st.reads === 2, { what: 'a read after focus' });
      await d.waitFor(() => models(d).length === 8, { what: 'the new model to appear' });
    } finally { Date.now = realNow; }
    await d.click(d.q('[data-library-refresh]'));
    await d.waitFor(() => st.reads === 3, { what: 'a read on Refresh' });
  });
});

test('when a refresh fails the last list stays, with a plain note that it is the earlier one', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler }, async (d) => {
    await mountPane(d);
    st.status = 500;
    await d.click(d.q('[data-library-refresh]'));
    await d.waitFor(() => d.q('[data-library-refresh-failed]'), { what: 'the refresh note' });
    assert.match(d.q('[data-library-refresh-failed]').textContent, /Could not refresh\. Showing the list from/);
    assert.equal(models(d).length, 7, 'the list is still there');
  });
});

test('a scan the server says is saved is labelled as one; an empty library says so', async () => {
  const stale = world({ tree: TREE({ stale: true }) });
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: stale.handler }, async (d) => {
    await mountPane(d);
    assert.match(d.q('[data-library-stale]').textContent, /saved scan/);
  });
  const empty = world({ tree: { generatedAt: 1, stale: false, sources: [], types: [] } });
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: empty.handler }, async (d) => {
    await mountPane(d);
    assert.match(d.q('[data-library-empty]').textContent, /no models in the library yet/);
  });
});

test('the German catalogue carries the library: tab, sections, badges and notes', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: st.handler, language: 'de-DE' }, async (d) => {
    const { whenReady } = await d.ssr('/src/v2/i18n/registry.ts');
    await mountPane(d);
    await whenReady('de-DE', 30000);
    await d.waitFor(() => /Bibliothek/.test(d.q('[data-models-view="library"]')?.textContent || ''), { timeout: 30000, what: 'the German tab' });
    assert.match(sections(d)[0].querySelector('h3').textContent, /Sprachmodelle/);
    assert.equal(d.q('[data-library-model$="/alpha-chat"] [data-state-badge]').textContent, 'Geladen');
    assert.equal(d.q('[data-library-model$="/gamma-old"] [data-state-badge]').textContent, 'Archiviert');
  });
});

test('the library writes no model names of its own, shows no sample data, and respects reduced motion', () => {
  const read = (...p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', ...p), 'utf8');
  for (const f of [['data', 'model-library.ts'], ['surfaces', 'ModelLibrary.tsx']]) {
    const src = read(...f);
    assert.doesNotMatch(src, /\b(?:qwen|llama|gemma|mistral|phi-?\d|deepseek|nemotron)\b/i, `${f.join('/')} names no model`);
    assert.doesNotMatch(src, /PreviewNote|data\/mock/, `${f.join('/')} shows no sample data`);
  }
  const ui = read('surfaces', 'ModelLibrary.tsx');
  assert.match(ui, /motion-reduce:transition-none/);
  assert.match(ui, /motion-safe:animate-spin/);
  assert.doesNotMatch(ui, /text-fg-subtle/, 'readable text only (contrast)');
});
