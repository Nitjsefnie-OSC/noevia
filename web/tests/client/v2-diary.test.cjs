'use strict';
const srcPath = require('./src-path.cjs');
// Parity group "Diary" (docs/qa/v2-parity-matrix-2026-11-29.md E2, E8): write today's entry and save it, edit a past day,
// conflict and storage-down handling, unsaved text coming back after a reload, and the day heading shown once. Pure rules
// live in src/v2/lib/diary-model.ts; the screen is rendered in jsdom through Vite's SSR pipeline against a small in-memory
// Diary (fetch stub). Synthetic text only: no real entry text is used anywhere here.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..');

let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
});
test.after(async () => { await server.close(); });
const loaded = new Map();
const ssr = (p) => { if (!loaded.has(p)) loaded.set(p, server.ssrLoadModule(p)); return loaded.get(p); };
const model = () => ssr('/src/v2/lib/diary-model.ts');

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const localDay = (d = new Date()) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
const TODAY = localDay();
const MONTH = TODAY.slice(0, 7);

// ── 1. Pure rules ──────────────────────────────────────────────────────────────────────────

test('an entry file splits into its date heading and the text, and goes back together unchanged', async () => {
  const { splitEntry, composeEntry } = await model();
  assert.deepEqual(splitEntry('# 2026-11-20\n\nA synthetic walk.\n', '2026-11-20'), { heading: '# 2026-11-20', body: 'A synthetic walk.\n' });
  assert.deepEqual(splitEntry('# November 20, 2026\n\nText\n', '2026-11-20'), { heading: '# November 20, 2026', body: 'Text\n' });
  assert.deepEqual(splitEntry('# 2026-11-20\r\n\r\nText\r\n', '2026-11-20'), { heading: '# 2026-11-20', body: 'Text\n' }, 'line endings are normalised');
  // A new day gets its heading; a file with no date heading (or another day's) is never given one.
  assert.deepEqual(splitEntry(null, '2026-11-21'), { heading: '# 2026-11-21', body: '' });
  assert.deepEqual(splitEntry('Just notes.\n', '2026-11-20'), { heading: null, body: 'Just notes.\n' });
  assert.deepEqual(splitEntry('# 2026-11-19\n\nOther day\n', '2026-11-20'), { heading: null, body: '# 2026-11-19\n\nOther day\n' });
  for (const content of ['# 2026-11-20\n\nA synthetic walk.\n', 'Just notes.\n', '# 2026-11-20\n']) {
    assert.equal(composeEntry(splitEntry(content, '2026-11-20')), content, 'round trip');
  }
  assert.equal(composeEntry({ heading: '# 2026-11-21', body: 'Hi  \n\n' }), '# 2026-11-21\n\nHi\n');
  assert.equal(composeEntry({ heading: null, body: '  ' }), '');
});

test('the reader shows a day heading once: the text under it drops its own heading line', async () => {
  const { dayBody } = await model();
  assert.equal(dayBody('# 2026-11-20\nA synthetic walk.\n', '2026-11-20'), 'A synthetic walk.');
  assert.equal(dayBody('## 2026-11-20\n\nA\n\nB\n', '2026-11-20'), 'A\n\nB');
  assert.equal(dayBody('No heading here\n', '2026-11-20'), 'No heading here');
});

test('dirty check ignores trailing space and line endings; day ids are real days', async () => {
  const { isEntryDirty, isDayId, entryPath, dayTitle } = await model();
  assert.equal(isEntryDirty('Hi\n', 'Hi'), false);
  assert.equal(isEntryDirty('a\nb', 'a\r\nb'), false);
  assert.equal(isEntryDirty('Hi', 'Hi there'), true);
  assert.equal(isDayId('2026-11-29'), true);
  assert.equal(isDayId('2026-02-30'), false);
  assert.equal(isDayId('29/11/2026'), false);
  assert.equal(entryPath('2026-11-29'), 'Entries/2026-11-29.md');
  assert.match(dayTitle('2026-11-29', '2026-11-29', 'en-GB'), /^Today, Sunday 29 November$/);
  assert.match(dayTitle('2026-11-28', '2026-11-29', 'en-GB'), /^Saturday,? 28 November 2026$/);
});

test('failed saves are worded in plain language and tell a conflict, an unsure save and a plain failure apart', async () => {
  const { saveFailure } = await model();
  const conflict = saveFailure(Object.assign(new Error('Entries/x.md changed. Compare the stored version before saving.'), { status: 409 }));
  assert.equal(conflict.kind, 'conflict');
  assert.match(conflict.message, /changed somewhere else/);
  const unsure = saveFailure(Object.assign(new Error('x'), { status: 503, code: 'diaryUnavailable', write: true }));
  assert.equal(unsure.kind, 'unsure', 'a write that timed out may have landed');
  assert.match(unsure.message, /may not have been saved/);
  assert.equal(saveFailure(Object.assign(new Error('x'), { status: 503, code: 'diaryUnavailable', write: false })).kind, 'failed');
  assert.equal(saveFailure(Object.assign(new Error('x'), { code: 'diaryUnavailable', saved: false })).kind, 'failed');
  assert.match(saveFailure(Object.assign(new Error('x'), { status: 424, code: 'storageLoginRejected' })).message, /did not accept its saved sign-in, so nothing was saved/);
  assert.match(saveFailure(Object.assign(new Error('x'), { code: 'storageThrottled', retryAfter: 90 })).message, /about 90 seconds/);
  assert.match(saveFailure(Object.assign(new Error('x'), { code: 'storageThrottled', retryAfter: 300 })).message, /about 5 minutes/);
  assert.match(saveFailure(new TypeError('Failed to fetch')).message, /^Could not save this entry\. Your text is still here/);
  assert.doesNotMatch(saveFailure(Object.assign(new Error('GET /api/diary/file failed'), { status: 500 })).message, /\/api\//, 'a route name never reaches the person');
  assert.match(saveFailure(Object.assign(new Error('The Diary folder is full'), { status: 507 })).message, /^The Diary folder is full\. Your text is still here/);
});

test('an unsaved draft is kept per account and day, listed, and removed when empty or cleared', async () => {
  const { readDraft, writeDraft, listDraftDays, draftKey } = await model();
  const data = new Map();
  const store = { get length() { return data.size; }, key: (i) => [...data.keys()][i] ?? null, getItem: (k) => data.get(k) ?? null, setItem: (k, v) => { data.set(k, String(v)); }, removeItem: (k) => { data.delete(k); } };
  writeDraft(store, 'u1', '2026-11-20', { text: 'synthetic words', version: 'v1' });
  writeDraft(store, 'u1', '2026-11-25', { text: 'more synthetic words', version: null });
  writeDraft(store, 'u2', '2026-11-26', { text: 'someone else', version: null });
  assert.deepEqual(readDraft(store, 'u1', '2026-11-20'), { text: 'synthetic words', version: 'v1' });
  assert.deepEqual(readDraft(store, 'u1', '2026-11-25'), { text: 'more synthetic words', version: null });
  assert.deepEqual(listDraftDays(store, 'u1'), ['2026-11-25', '2026-11-20'], 'only this account, newest first');
  writeDraft(store, 'u1', '2026-11-25', { text: '   ', version: null });
  assert.equal(data.has(draftKey('u1', '2026-11-25')), false, 'blank text keeps no draft');
  writeDraft(store, 'u1', '2026-11-20', null);
  assert.deepEqual(listDraftDays(store, 'u1'), []);
  data.set(draftKey('u1', '2026-11-27'), '{not json');
  assert.equal(readDraft(store, 'u1', '2026-11-27'), null, 'a damaged draft is ignored');
  assert.doesNotThrow(() => writeDraft({ setItem() { throw new Error('full'); }, removeItem() { throw new Error('off'); } }, 'u1', '2026-11-20', { text: 'x', version: null }), 'storage that is off never throws');
});

// ── DOM harness: jsdom globals, a fetch stub backed by one in-memory Diary ─────────────────────

async function withDom(fn, { files = {}, elsewhere = {} } = {}) {
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/ui-v2.html', pretendToBeVisual: true });
  const w = dom.window;
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const saved = {};
  const domNames = Object.getOwnPropertyNames(w).filter((k) => /^(HTML|SVG)\w*Element$|^(Element|Node|Event|MouseEvent|KeyboardEvent|MutationObserver|DocumentFragment|CustomEvent|FocusEvent|BeforeUnloadEvent)$/.test(k));
  const names = ['window', 'document', 'localStorage', 'sessionStorage', 'fetch', 'Headers', 'ResizeObserver', 'IS_REACT_ACT_ENVIRONMENT', 'getComputedStyle', 'requestAnimationFrame', 'cancelAnimationFrame', ...domNames];
  for (const k of names) saved[k] = Object.getOwnPropertyDescriptor(global, k);
  Object.assign(global, { window: w, document: w.document, localStorage: w.localStorage, sessionStorage: w.sessionStorage, Headers: w.Headers, ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true, getComputedStyle: w.getComputedStyle.bind(w), requestAnimationFrame: (f) => setTimeout(f, 0), cancelAnimationFrame: clearTimeout });
  for (const k of domNames) Object.defineProperty(global, k, { value: w[k], configurable: true, writable: true });
  let counter = 1;
  const world = { files: {}, elsewhere: { ...elsewhere }, requests: [], failNext: null, edits: [] };
  for (const [p, content] of Object.entries(files)) world.files[p] = { content, version: 'v1' };
  const monthLog = (month) => [
    ...Object.keys(world.files).filter((f) => f.startsWith(`Entries/${month}-`)).map((f) => world.files[f].content),
    ...Object.entries(world.elsewhere).filter(([d]) => d.startsWith(month)).map(([, c]) => c),
  ].join('\n');
  global.fetch = async (input, init = {}) => {
    const u = String(input).replace(/^https?:\/\/[^/]+/, '');
    const method = (init.method || 'GET').toUpperCase();
    const body = init.body ? JSON.parse(init.body) : undefined;
    world.requests.push({ url: u, method, body });
    // The storage health read (E5): a healthy, backed-up Diary, so no warning banner shares the screen with the save messages tested here.
    if (u === '/api/diary/storage-status') return json({ mode: 'managed', backup: 'complete', lastBackedUp: 1700000000 });
    if (u.startsWith('/api/diary/on-this-day')) return json({ today: TODAY, timezone: 'UTC', entries: [] });
    if (u === '/api/integrations/storage') return json({ kind: 'nextcloud', baseUrl: '', username: '', corpusRoot: '' });
    if (u === '/api/diary/source') {
      const ids = new Set([...Object.keys(world.files).map((f) => /^Entries\/(\d{4}-\d{2})-/.exec(f)?.[1]), ...Object.keys(world.elsewhere).map((d) => d.slice(0, 7))].filter(Boolean));
      return json({ source: 'synthetic', months: [...ids].sort().reverse().map((id) => ({ id, label: id })) });
    }
    let m;
    if ((m = /^\/api\/diary\/today\?month=(.+)$/.exec(u))) return json({ todayLog: monthLog(decodeURIComponent(m[1])), standing: '' });
    if (u === '/api/diary/file' && method === 'POST') { const f = world.files[body.path]; return json({ path: body.path, content: f ? f.content : null, version: f ? f.version : null }); }
    if (u === '/api/diary/file' && method === 'PUT') {
      const fail = world.failNext; world.failNext = null;
      if (fail === 'unsure') return json({ error: 'The Diary is down.', code: 'diaryUnavailable' }, 503);
      if (fail === 'storage-login') return json({ error: 'rejected', code: 'storageLoginRejected' }, 424);
      const cur = world.files[body.path];
      if ((cur ? cur.version : null) !== (body.version ?? null)) return json({ error: 'changed' }, 409);
      counter += 1;
      world.files[body.path] = { content: body.content, version: `v${counter}` };
      world.edits.push(body.path);
      return json({ path: body.path, content: body.content, version: `v${counter}` });
    }
    return json({ error: 'not found' }, 404);
  };
  // Another browser changes a day behind the editor's back.
  world.externalEdit = (p, content) => { counter += 1; world.files[p] = { content, version: `v${counter}` }; };
  const logged = [];
  const realConsole = {};
  for (const k of ['log', 'info', 'warn', 'error', 'debug']) { realConsole[k] = console[k]; console[k] = (...a) => { logged.push(a.map(String).join(' ')); }; }
  const React = require('react');
  const { createRoot } = require('react-dom/client');
  const { act } = React;
  let root = createRoot(w.document.getElementById('root'));
  const mount = async (el) => { await act(async () => { root.render(el); }); };
  const unmount = async () => { await act(async () => { root.unmount(); }); root = createRoot(w.document.getElementById('root')); };
  const settle = (ms = 40) => act(async () => { await new Promise((r) => setTimeout(r, ms)); });
  const setValue = async (el, value) => {
    await act(async () => {
      const proto = el instanceof w.HTMLTextAreaElement ? w.HTMLTextAreaElement.prototype : w.HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
      el.dispatchEvent(new w.Event('input', { bubbles: true }));
    });
  };
  const click = (el) => act(async () => { el.dispatchEvent(new w.MouseEvent('click', { bubbles: true, cancelable: true })); });
  const q = (sel) => w.document.querySelector(sel);
  const qa = (sel) => [...w.document.querySelectorAll(sel)];
  const byText = (tag, text) => qa(tag).find((n) => n.textContent.includes(text));
  const { ShellContext } = await ssr('/src/v2/shell/shell-context.tsx');
  const { SessionContext } = await ssr('/src/v2/data/session.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  const user = { id: 'u-test', username: 'tester', displayName: 'Tester', role: 'member', disabled: false, diaryEnabled: true };
  const screen = async () => {
    const { DiarySurface } = await ssr('/src/v2/surfaces/Diary.tsx');
    return React.createElement(SessionContext.Provider, { value: { user, signOut: async () => {} } }, React.createElement(ShellContext.Provider, { value: shell }, React.createElement(DiarySurface)));
  };
  try {
    return await fn({ React, mount, unmount, screen, settle, setValue, click, q, qa, byText, w, world, logged, act });
  } finally {
    await act(async () => { root.unmount(); });
    for (const k of Object.keys(realConsole)) console[k] = realConsole[k];
    for (const [k, d] of Object.entries(saved)) { if (d) Object.defineProperty(global, k, d); else delete global[k]; }
    dom.window.close();
  }
}

const puts = (world) => world.requests.filter((r) => r.method === 'PUT');
const PAST = '2026-11-20';
const PAST_FILE = { [`Entries/${PAST}.md`]: `# ${PAST}\n\nA synthetic walk by the river.\n` };

// ── 2. Write today's entry ─────────────────────────────────────────────────────────────────

test('today: an empty Diary opens a real writing box, Save is off until there is text, and the entry is saved to its day file and read back', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world }) => {
    await mount(await screen());
    await settle();
    const box = q('textarea[aria-label="Diary entry"]');
    assert.ok(box, 'a writing box');
    assert.equal(box.readOnly, false);
    const text = document.body.textContent;
    assert.doesNotMatch(text, /classic/i, 'no link back to the classic Diary');
    assert.doesNotMatch(text, /does not write|Not saved: this preview|Sample/, 'no fake preview text');
    assert.match(text, /Today, /);
    assert.equal(byText('button', 'Save entry').disabled, true, 'nothing to save yet');
    await setValue(box, 'A synthetic quiet day.');
    assert.match(box.closest('section').querySelector('[role=status]').textContent, /Not saved yet/);
    assert.equal(byText('button', 'Save entry').disabled, false);
    await click(byText('button', 'Save entry'));
    await settle();
    assert.equal(puts(world).length, 1);
    assert.deepEqual(puts(world)[0].body, { path: `Entries/${TODAY}.md`, content: `# ${TODAY}\n\nA synthetic quiet day.\n`, version: null });
    assert.equal(world.files[`Entries/${TODAY}.md`].content, `# ${TODAY}\n\nA synthetic quiet day.\n`);
    assert.equal(q('textarea[aria-label="Diary entry"]').value, 'A synthetic quiet day.');
    assert.equal(byText('span', 'Saved.') != null, true);
    assert.equal(byText('button', 'Save entry').disabled, true, 'saved: nothing left to save');
    // The month list was read again, so the new month is offered and chosen.
    assert.ok(world.requests.some((r) => r.url === `/api/diary/today?month=${MONTH}`));
    assert.equal(window.sessionStorage.length, 0, 'a saved entry leaves no draft behind');
  });
});

test('past day: Edit opens that day with the heading kept out of the box, and saving sends the version it read', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    await settle();
    const article = qa('article').find((a) => a.textContent.includes('synthetic walk'));
    assert.ok(article, 'the saved day is listed');
    assert.doesNotMatch(article.textContent, new RegExp(PAST), 'the day heading is shown once, not repeated from the text');
    assert.equal(qa('article').filter((a) => a.textContent.includes('synthetic walk')).length, 1);
    await click(q('button[aria-label^="Edit Friday 20 November 2026"], button[aria-label^="Edit "]'));
    await settle();
    const box = q('textarea[aria-label="Diary entry"]');
    assert.equal(box.value, 'A synthetic walk by the river.', 'the date heading is not in the box');
    assert.equal(qa('article').some((a) => a.textContent.includes('synthetic walk')), false, 'the open day is not also listed below');
    assert.ok(byText('button', 'Back to today'));
    await setValue(box, 'A synthetic walk by the river, then rain.');
    await click(byText('button', 'Save entry'));
    await settle();
    assert.deepEqual(puts(world)[0].body, { path: `Entries/${PAST}.md`, content: `# ${PAST}\n\nA synthetic walk by the river, then rain.\n`, version: 'v1' });
    await click(byText('button', 'Back to today'));
    await settle();
    assert.ok(qa('article').some((a) => a.textContent.includes('then rain')), 'the reader shows the saved change');
  }, { files: PAST_FILE });
});

test('a failed save keeps the text, says so in plain words, and can be tried again', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world, logged }) => {
    await mount(await screen());
    await settle();
    await setValue(q('textarea'), 'Synthetic words that must survive.');
    world.failNext = 'unsure';
    await click(byText('button', 'Save entry'));
    await settle();
    const alert = q('[role=alert]').textContent;
    assert.match(alert, /may not have been saved/);
    assert.doesNotMatch(alert, /diaryUnavailable|\/api\//);
    assert.equal(q('textarea').value, 'Synthetic words that must survive.');
    assert.equal(byText('button', 'Save entry').disabled, false, 'still unsaved, so Save is on');
    assert.ok(byText('button', 'Reload this day to check'));
    await click(byText('button', 'Save entry'));
    await settle();
    assert.equal(q('[role=alert]'), null);
    assert.equal(world.files[`Entries/${TODAY}.md`].content, `# ${TODAY}\n\nSynthetic words that must survive.\n`);
    world.failNext = 'storage-login';
    await setValue(q('textarea'), 'Synthetic words that must survive, again.');
    await click(byText('button', 'Save entry'));
    await settle();
    assert.match(q('[role=alert]').textContent, /did not accept its saved sign-in, so nothing was saved/);
    assert.equal(q('textarea').value, 'Synthetic words that must survive, again.');
    // Entry text is never written to the console.
    assert.equal(logged.some((l) => /synthetic words/i.test(l)), false, 'entry text is not logged');
  });
});

// ── 3. Conflict: the day changed somewhere else ────────────────────────────────────────────

test('conflict: a day changed elsewhere is not overwritten; the person chooses the saved version or keeps theirs (both ask first)', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    await settle();
    await click(q('button[aria-label^="Edit "]'));
    await settle();
    await setValue(q('textarea'), 'My synthetic rewrite.');
    world.externalEdit(`Entries/${PAST}.md`, `# ${PAST}\n\nSynthetic text from another device.\n`);
    await click(byText('button', 'Save entry'));
    await settle();
    assert.equal(world.edits.length, 0, 'nothing was written over the other change');
    assert.match(q('[role=alert]').textContent, /changed somewhere else/);
    assert.equal(q('textarea').value, 'My synthetic rewrite.', 'my text is still there');
    assert.match(document.body.textContent, /What is saved now/);
    assert.match(document.body.textContent, /Synthetic text from another device\./);
    assert.equal(byText('button', 'Save entry').disabled, true, 'plain Save is off until a choice is made');
    // Keep mine: a confirm first; cancelling changes nothing.
    await click(byText('button', 'Keep mine and replace it'));
    assert.ok(q('[role=alertdialog]'));
    await click(byText('[role=alertdialog] button', 'Keep editing'));
    assert.equal(world.edits.length, 0);
    await click(byText('button', 'Keep mine and replace it'));
    await click(byText('[role=alertdialog] button', 'Replace it'));
    await settle();
    assert.equal(world.files[`Entries/${PAST}.md`].content, `# ${PAST}\n\nMy synthetic rewrite.\n`);
    assert.equal(q('[role=alert]'), null);
    assert.equal(qa('[role=alertdialog]').length, 0);
  }, { files: PAST_FILE });
});

test('conflict: "Use the saved version" replaces the box with what is saved, after a confirm', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    await settle();
    await click(q('button[aria-label^="Edit "]'));
    await settle();
    await setValue(q('textarea'), 'My synthetic rewrite.');
    world.externalEdit(`Entries/${PAST}.md`, `# ${PAST}\n\nSynthetic text from another device.\n`);
    await click(byText('button', 'Save entry'));
    await settle();
    await click(byText('button', 'Use the saved version'));
    await click(byText('[role=alertdialog] button', 'Use saved version'));
    await settle();
    assert.equal(q('textarea').value, 'Synthetic text from another device.');
    assert.equal(q('[role=alert]'), null);
    assert.equal(world.edits.length, 0, 'no write happened');
    assert.equal(window.sessionStorage.length, 0);
  }, { files: PAST_FILE });
});

// ── 4. Unsaved text comes back ─────────────────────────────────────────────────────────────

test('recovery: unsaved text survives a reload, a draft for another day is offered, and discard asks first', async () => {
  await withDom(async ({ mount, unmount, screen, settle, setValue, click, q, qa, byText, world }) => {
    await mount(await screen());
    await settle();
    await setValue(q('textarea'), 'Unsaved synthetic thoughts for today.');
    // Open another day, type there too: the first one is kept, not lost.
    await click(q('[data-journal-list]'));
    await settle();
    await click(q('button[aria-label^="Edit "]'));
    await settle();
    await setValue(q('textarea'), 'Unsaved synthetic thoughts for the past day.');
    assert.match(document.body.textContent, /You have unsaved writing for Today/);
    // Reload: a fresh screen reads the same tab storage.
    await unmount();
    await mount(await screen());
    await settle();
    assert.equal(q('textarea').value, 'Unsaved synthetic thoughts for today.');
    assert.match(document.body.textContent, /Your unsaved writing from earlier is back/);
    assert.match(document.body.textContent, /You have unsaved writing for .*2026/, 'the past day is offered');
    assert.equal(byText('button', 'Save entry').disabled, false);
    // Continue the past day's draft.
    await click(byText('button', 'Continue it'));
    await settle();
    // The past day opens as a day (notes): the restored, unsaved text is shown there with Save entry on.
    assert.ok(q('[data-diary-notes]').textContent.includes('Unsaved synthetic thoughts for the past day.'));
    assert.equal(byText('button', 'Save entry').disabled, false);
    // Discard today's draft (now listed as the other one): a confirm first.
    await click(byText('button', 'Discard'));
    assert.match(q('[role=alertdialog]').textContent, /Discard this unsaved writing/);
    await click(byText('[role=alertdialog] button', 'Keep it'));
    assert.equal(window.sessionStorage.length, 2, 'cancelling keeps both drafts');
    await click(byText('button', 'Discard'));
    await click(byText('[role=alertdialog] button', 'Discard'));
    await settle();
    assert.equal(window.sessionStorage.length, 1, 'only the open day keeps a draft');
    assert.equal(qa('[role=note]').some((n) => /You have unsaved writing/.test(n.textContent)), false);
    assert.equal(world.edits.length, 0, 'recovery never writes to the Diary by itself');
  }, { files: PAST_FILE });
});

test('recovery: a draft that was started against an older saved day is not saved over the newer one', async () => {
  await withDom(async ({ mount, unmount, screen, settle, setValue, q, byText, world }) => {
    await mount(await screen());
    await settle();
    await setValue(q('textarea'), 'Draft written against the first version.');
    await unmount();
    world.externalEdit(`Entries/${TODAY}.md`, `# ${TODAY}\n\nSynthetic text saved in between.\n`);
    await mount(await screen());
    await settle();
    assert.equal(q('textarea').value, 'Draft written against the first version.');
    assert.match(q('[role=alert]').textContent, /changed somewhere else since you started this text/);
    assert.equal(byText('button', 'Save entry').disabled, true);
    assert.equal(world.edits.length, 0);
  });
});

// ── 5. Guards ──────────────────────────────────────────────────────────────────────────────

test('saving an empty box over a day with text asks before it clears the day', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    await settle();
    await click(q('button[aria-label^="Edit "]'));
    await settle();
    await setValue(q('textarea'), '');
    await click(byText('button', 'Save entry'));
    assert.match(q('[role=alertdialog]').textContent, /Clear this day\?/);
    assert.equal(puts(world).length, 0, 'nothing is sent before the confirm');
    await click(byText('[role=alertdialog] button', 'Clear the day'));
    await settle();
    assert.equal(world.files[`Entries/${PAST}.md`].content, `# ${PAST}\n`, 'the heading stays, the writing is gone');
  }, { files: PAST_FILE });
});

test('a day kept somewhere other than its day file is shown but not copied: no writing box for it', async () => {
  await withDom(async ({ mount, screen, settle, click, q, qa, byText, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    await settle();
    await click(q('button[aria-label^="Edit "]'));
    await settle();
    assert.equal(q('textarea'), null);
    assert.match(document.body.textContent, /kept in a different place/);
    assert.ok(qa('article').some((a) => a.textContent.includes('Synthetic note kept elsewhere')), 'the day is still readable');
    assert.equal(world.edits.length, 0);
  }, { elsewhere: { '2026-10-05': '## 2026-10-05\nSynthetic note kept elsewhere.\n' } });
});

test('another day can be opened by date, and the date box stops at today', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText }) => {
    await mount(await screen());
    await settle();
    const date = q('#diary-other-day');
    assert.equal(date.max, TODAY);
    assert.equal(byText('button', 'Open day').disabled, true);
    await setValue(date, '2026-09-14');
    assert.equal(byText('button', 'Open day').disabled, false);
    await click(byText('button', 'Open day'));
    await settle();
    assert.ok(qa('h2').some((h) => /14 September 2026|September 14, 2026/.test(h.textContent)), 'the opened day is titled');
    assert.equal(q('textarea').value, '');
  });
});

test('the screen source holds no preview leftovers or logging, and reads errors through plainError', async () => {
  const src = fs.readFileSync(srcPath('v2', 'surfaces', 'Diary.tsx'), 'utf8') + fs.readFileSync(srcPath('v2', 'surfaces', 'DiaryEditor.tsx'), 'utf8');
  assert.doesNotMatch(src, /DiaryPreview|MiniCalendar|ENTRY_DAYS|Writing a new entry is in the classic/);
  assert.doesNotMatch(src, /console\./, 'no logging anywhere near entry text');
  assert.match(src, /plainError\(/);
});

test('calendar opens exactly the chosen file without a write, then restores its single tab stop', async () => {
  await withDom(async ({ mount, screen, settle, click, q, qa, w, world, act }) => {
    await mount(await screen());
    await settle();
    const active = () => q('button[data-day][tabindex="0"]');
    assert.equal(active()?.dataset.day, TODAY);
    assert.equal(qa('[data-day][tabindex="0"]').length, 1);
    assert.ok(qa('[data-day]').filter(n => n.dataset.day > TODAY).every(n => n.disabled));
    await act(async () => active().dispatchEvent(new w.KeyboardEvent('keydown', { key: 'PageUp', bubbles: true })));
    await settle();
    const chosen = active().dataset.day;
    assert.ok(chosen.slice(0, 7) < MONTH);
    assert.equal(w.document.activeElement, active());
    await click(active());
    await settle();
    assert.ok(world.requests.some(r => r.method === 'POST' && r.body?.path === 'Entries/' + chosen + '.md'));
    assert.ok(q('[data-diary-notes]'), 'the chosen day opens as notes');
    assert.equal(puts(world).length, 0);
    await click(q('[data-back-month]'));
    await settle();
    assert.equal(active().dataset.day, chosen);
    assert.equal(w.document.activeElement, active());
  });
});

test('calendar follows local weeks and UTC month boundaries and clips future days', async () => {
  const { moveDay, intensity } = await ssr('/src/v2/surfaces/DiaryCalendar.tsx');
  const move = (from, key, first = 1) => moveDay(from, key, first, '2024-12-11');
  assert.equal(move('2024-03-31', 'PageUp'), '2024-02-29');
  assert.equal(move('2024-03-10', 'ArrowRight'), '2024-03-11');
  assert.equal(move('2024-03-01', 'ArrowLeft'), '2024-02-29');
  assert.equal(move('2024-12-11', 'Home'), '2024-12-09');
  assert.equal(move('2024-12-11', 'Home', 0), '2024-12-08');
  assert.equal(move('2024-12-11', 'End'), '2024-12-11');
  assert.equal(move('2024-12-11', 'ArrowDown'), '2024-12-11');
  assert.equal(move('2024-12-11', 'Enter'), null);
  assert.deepEqual([0, 1, 35, 36, 70, 71].map(intensity), [0, 1, 1, 2, 2, 3]);
});

// ── D3: This month beside the calendar and as a sheet (redesign 1G) ─────────────────────────────

const FIRST = `${MONTH}-01`;
const MONTH_FILES = TODAY === FIRST
  ? { [`Entries/${TODAY}.md`]: `# ${TODAY}\n\nOne synthetic two three four.\n` }
  : { [`Entries/${FIRST}.md`]: `# ${FIRST}\n\nOne two three.\n`, [`Entries/${TODAY}.md`]: `# ${TODAY}\n\nOne synthetic two three four.\n` };

test('this month: the summary counts the loaded month only, lists written days newest first, and a day opens its file with no write and no extra read', async () => {
  await withDom(async ({ mount, screen, settle, click, q, qa, world }) => {
    await mount(await screen());
    await settle();
    const aside = await (async () => { for (let i = 0; i < 40 && !q('.journal-aside [data-month-summary]'); i++) await settle(); return q('.journal-aside'); })();
    assert.ok(aside, 'the summary is drawn once the month is read');
    const days = Object.keys(MONTH_FILES).sort().reverse();
    const words = TODAY === FIRST ? 5 : 3 + 5;
    assert.match(aside.textContent, new RegExp(`${days.length} days? written · ${words} words?`));
    assert.deepEqual(qa('.journal-aside [data-summary-day]').map((b) => b.dataset.summaryDay), days.map((p) => p.slice(8, 18)));
    const monthReads = () => world.requests.filter((r) => r.url.startsWith('/api/diary/today?month=')).length;
    const before = monthReads();
    const target = days[days.length - 1].slice(8, 18);
    await click(q(`.journal-aside [data-summary-day="${target}"]`));
    await settle();
    assert.ok(world.requests.some((r) => r.method === 'POST' && r.body?.path === `Entries/${target}.md`), 'the chosen day file is opened');
    assert.equal(puts(world).length, 0, 'opening a day writes nothing');
    assert.ok(monthReads() - before <= 1, 'no background reads for the summary');
  }, { files: MONTH_FILES });
});

test('this month: an empty month says so instead of showing an empty list', async () => {
  await withDom(async ({ mount, screen, settle, q }) => {
    await mount(await screen());
    for (let i = 0; i < 40 && !q('.journal-aside [data-month-summary]'); i++) await settle();
    assert.match(q('.journal-aside').textContent, /Nothing written this month yet\./);
  }, { files: {} });
});

test('this month: on a narrow screen the same summary opens as a sheet and a day in it opens that day', async () => {
  await withDom(async ({ mount, screen, settle, click, q, world }) => {
    await mount(await screen());
    for (let i = 0; i < 40 && !q('.journal-month-button'); i++) await settle();
    const button = q('.journal-month-button');
    assert.ok(button, 'the This month button is there once the month is read');
    assert.equal(button.getAttribute('aria-haspopup'), 'dialog');
    await click(button);
    await settle(120);
    const sheet = document.querySelector('[data-slot="drawer-content"] [data-month-summary]');
    assert.ok(sheet, 'the sheet holds the month summary');
    await click(sheet.querySelector('[data-summary-day]'));
    await settle(120);
    assert.equal(document.querySelector('[data-slot="drawer-content"]'), null, 'the sheet closes');
    assert.ok(world.requests.some((r) => r.method === 'POST' && /^Entries\/\d{4}-\d{2}-\d{2}\.md$/.test(r.body?.path ?? '')));
    assert.equal(puts(world).length, 0);
  }, { files: MONTH_FILES });
});

// ── D2: a day opened from the calendar reads as notes (redesign 1G) ─────────────────────────────

const notesModel = () => ssr('/src/v2/lib/diary-notes.ts');

test('notes: only `## HH:MM` headings already in the file split a day; nothing else, and no time is made up', async () => {
  const { parseNotes } = await notesModel();
  assert.deepEqual(parseNotes(''), []);
  assert.deepEqual(parseNotes('One piece of writing.\n\n## Garden\n\nStill the same note.').map((n) => [n.time, n.text]),
    [[null, 'One piece of writing.\n\n## Garden\n\nStill the same note.']], 'an ordinary heading does not split a note');
  const body = 'Morning words.\n\n## 09:15\n\nFirst synthetic note.\n\n## 20:40\n\nSecond line one.\nSecond line two.\n';
  assert.deepEqual(parseNotes(body).map((n) => [n.time, n.text]), [[null, 'Morning words.'], ['09:15', 'First synthetic note.'], ['20:40', 'Second line one.\nSecond line two.']]);
  for (const n of parseNotes(body)) assert.equal(body.slice(n.start, n.end), n.text, 'offsets point at the note text');
  assert.deepEqual(parseNotes('## 25:00\n\nNot a time.').map((n) => n.time), [null], '25:00 is not a clock time');
  assert.deepEqual(parseNotes('## 07:05').map((n) => [n.time, n.text]), [['07:05', '']], 'an empty timed note is still a note');
});

test('notes: adding appends under its own time and editing changes only that note; every other byte stays', async () => {
  const { appendNote, replaceNote, noteTime } = await notesModel();
  assert.equal(appendNote('', '  New synthetic note. ', '08:00'), '## 08:00\n\nNew synthetic note.');
  assert.equal(appendNote('Old words.\n\n', 'Next.', '21:05'), 'Old words.\n\n## 21:05\n\nNext.');
  assert.equal(appendNote('Old words.', '   ', '21:05'), 'Old words.', 'an empty note adds nothing');
  const body = 'Lead *kept*  \n\n## 09:15\n\nFirst synthetic note.\n\n\n## 20:40\n\nSecond.\n';
  const edited = replaceNote(body, 1, 'First note, changed.');
  assert.equal(edited, 'Lead *kept*  \n\n## 09:15\n\nFirst note, changed.\n\n\n## 20:40\n\nSecond.\n', 'spacing, emphasis and other notes untouched');
  assert.equal(replaceNote(body, 9, 'x'), body, 'an unknown note changes nothing');
  assert.equal(replaceNote('## 07:05', 0, 'Filled in.'), '## 07:05\n\nFilled in.');
  assert.equal(replaceNote('## 07:05\n## 08:00\n\nB.', 0, 'A.'), '## 07:05\n\nA.\n\n## 08:00\n\nB.');
  assert.match(noteTime(new Date(2026, 0, 2, 7, 4)), /^07:04$/);
});

test('day view: a day opens as notes, a new note is saved to the day file with its time and the version it read', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, world }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    assert.ok(q('[data-diary-notes]'), 'the day opens as notes');
    assert.deepEqual(qa('[data-diary-note]').map((n) => n.textContent.includes('A synthetic walk by the river.')), [true]);
    assert.equal(q('[data-diary-note] time'), null, 'a note with no time in the file shows none');
    assert.equal(byText('button', 'Add note').disabled, true);
    await setValue(q('textarea[aria-label="New note"]'), 'A second synthetic note.');
    await click(byText('button', 'Add note'));
    await settle();
    const put = puts(world)[0].body;
    assert.equal(put.version, 'v1');
    assert.equal(put.path, `Entries/${PAST}.md`);
    assert.match(put.content, new RegExp(`^# ${PAST}\\n\\nA synthetic walk by the river\\.\\n\\n## ([01]\\d|2[0-3]):[0-5]\\d\\n\\nA second synthetic note\\.\\n$`));
    assert.equal(qa('[data-diary-note]').length, 2);
    assert.match(q('[data-diary-note="1"] time').textContent, /^\d\d:\d\d$/);
    assert.equal(q('textarea[aria-label="New note"]').value, '', 'the box is empty once the note is saved');
  }, { files: PAST_FILE });
});

test('day view: Edit changes one note only, and Whole page shows the full text and is remembered', async () => {
  const files = { [`Entries/${PAST}.md`]: `# ${PAST}\n\nLead words.\n\n## 09:15\n\nFirst synthetic note.\n\n## 20:40\n\nSecond synthetic note.\n` };
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, world, w }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    assert.deepEqual(qa('[data-diary-note] time').map((n) => n.textContent), ['09:15', '20:40']);
    await click(q('button[aria-label="Edit note 2"]'));
    await settle();
    const box = q('textarea[aria-label="Edit note 2"]');
    assert.equal(box.value, 'First synthetic note.');
    assert.equal(byText('button', 'Save note').disabled, true, 'nothing to save until the text changes');
    await setValue(box, 'First synthetic note, revised.');
    await click(byText('button', 'Save note'));
    await settle();
    assert.equal(puts(world)[0].body.content, `# ${PAST}\n\nLead words.\n\n## 09:15\n\nFirst synthetic note, revised.\n\n## 20:40\n\nSecond synthetic note.\n`);
    await click(byText('button', 'Whole page'));
    await settle();
    assert.match(q('textarea[aria-label="Diary entry"]').value, /## 09:15\n\nFirst synthetic note, revised\./);
    assert.equal(JSON.parse(w.localStorage.getItem('noevia.v2.diaryDayLayout')), 'page');
  }, { files });
});

test('day view: a note added while the day changed elsewhere is not saved over it; the conflict choice appears and the note stays', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    world.externalEdit(`Entries/${PAST}.md`, `# ${PAST}\n\nChanged in another synthetic browser.\n`);
    await setValue(q('textarea[aria-label="New note"]'), 'A note written at the same time.');
    await click(byText('button', 'Add note'));
    await settle();
    assert.equal(world.files[`Entries/${PAST}.md`].content, `# ${PAST}\n\nChanged in another synthetic browser.\n`, 'the other change is kept');
    assert.ok(byText('button', 'Use the saved version'), 'the person chooses');
    assert.ok(q('[data-diary-notes]').textContent.includes('A note written at the same time.'), 'the note is still on screen');
    assert.equal(byText('button', 'Add note').disabled, true, 'no new note while the conflict is open');
  }, { files: PAST_FILE });
});

test('day view: a half-written note comes back after a reload in the same tab', async () => {
  await withDom(async ({ mount, unmount, screen, settle, setValue, click, q, byText }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    await setValue(q('textarea[aria-label="New note"]'), 'Half a synthetic thought');
    await unmount();
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    assert.equal(q('textarea[aria-label="New note"]').value, 'Half a synthetic thought');
  }, { files: PAST_FILE });
});

// ── D3b: search inside the loaded month, List view (redesign 1G) ─────────────────────────────

test('month search: words are folded for case and accents, every word must appear, and an empty search matches all', async () => {
  const { searchWords, dayMatches } = await model();
  assert.deepEqual(searchWords('  Café   RIVER '), ['cafe', 'river']);
  assert.deepEqual(searchWords('   '), []);
  assert.equal(dayMatches('A synthetic walk by the river.', []), true);
  assert.equal(dayMatches('Café with a synthetic friend.', searchWords('cafe')), true);
  assert.equal(dayMatches('Cafe with a synthetic friend.', searchWords('CAFÉ')), true);
  assert.equal(dayMatches('A synthetic walk by the river.', searchWords('river walk')), true, 'any order');
  assert.equal(dayMatches('A synthetic walk by the river.', searchWords('river rain')), false, 'every word');
});

const SEARCH_FILES = {
  'Entries/2026-11-20.md': '# 2026-11-20\n\nA synthetic walk by the river.\n',
  'Entries/2026-11-24.md': '# 2026-11-24\n\nCafé with a synthetic friend, then rain.\n',
};

test('month search: the List view filters the loaded days with no new request, counts them, says when none match, and Clear and Escape bring them back', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, w, act, world }) => {
    await mount(await screen());
    await settle();
    await click(q('[data-journal-list]'));
    for (let i = 0; i < 40 && qa('article').length < 2; i++) await settle();
    assert.equal(qa('article').length, 2, 'both synthetic days are listed');
    const box = q('[data-diary-search] input[role="searchbox"]');
    assert.ok(box, 'the search box is there once the month is read');
    assert.equal(box.getAttribute('aria-label'), 'Search this month');
    assert.equal(q('[data-diary-search] [role="status"]').textContent, '', 'no count until something is typed');
    const before = world.requests.length;
    await setValue(box, 'cafe');
    await settle();
    assert.deepEqual(qa('article').map((a) => a.textContent.includes('synthetic friend')), [true]);
    assert.equal(q('[data-diary-search] [role="status"]').textContent, 'Days shown: 1 of 2');
    await setValue(box, 'river rain');
    await settle();
    assert.equal(qa('article').length, 0);
    assert.ok(q('[data-diary-search]').textContent.includes('No day this month has all of those words.'));
    await click(byText('button', 'Clear search'));
    await settle();
    assert.equal(qa('article').length, 2);
    assert.equal(w.document.activeElement, q('[data-diary-search] input[role="searchbox"]'), 'focus goes back to the box');
    await setValue(q('[data-diary-search] input[role="searchbox"]'), 'walk');
    await settle();
    assert.equal(qa('article').length, 1);
    await act(async () => q('[data-diary-search] input[role="searchbox"]').dispatchEvent(new w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    await settle();
    assert.equal(qa('article').length, 2, 'Escape clears the search');
    assert.deepEqual(world.requests.slice(before).filter((r) => r.url.startsWith("/api/diary")).map((r) => r.method + " " + r.url), [], "searching reads no Diary data");
    assert.equal(puts(world).length, 0, 'and writes nothing');
  }, { files: SEARCH_FILES });
});

// ── The order of the page: writing first, the month under it ────────────────────────────────

test('the page opens with the box for today, then the month, then "On this day"; the reading and focus order is the same', async () => {
  await withDom(async ({ mount, screen, settle, click, q, qa, w, world }) => {
    await mount(await screen());
    await settle();
    const order = (...sels) => { const all = sels.map((s) => { const e = q(s); assert.ok(e, s); return e; }); for (let i = 1; i < all.length; i += 1) assert.ok(all[i - 1].compareDocumentPosition(all[i]) & w.Node.DOCUMENT_POSITION_FOLLOWING, `${sels[i - 1]} stands before ${sels[i]}`); };
    order('h1', '#diary-entry-box', '[data-journal-list]', '.journal-days', '#diary-other-day', '[data-diary-on-this-day]');
    assert.equal(qa('[data-diary-section="journal"] [tabindex]').filter((e) => e.tabIndex > 0).length, 0, 'nothing jumps the order');
    await click(q('[data-journal-list]'));
    await settle();
    order('h1', '#diary-entry-box', '[data-journal-list]', '[data-diary-search]', '[data-diary-on-this-day]');
    const reads = world.requests.filter((r) => r.url === '/api/diary/file').length;
    assert.equal(reads, 1, 'another view of the same day reads nothing again');
  }, { files: PAST_FILE });
});

test('unsaved words stay in the box, the same box, when the view changes between month and list', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, world }) => {
    await mount(await screen());
    await settle();
    const box = q('#diary-entry-box');
    await setValue(box, 'Made-up words, not saved.');
    await click(q('[data-journal-list]'));
    await settle();
    assert.ok(q('#diary-entry-box') === box, 'the box was not built again');
    assert.equal(box.value, 'Made-up words, not saved.');
    await click(byText('.journal-view button', 'Calendar'));
    await settle();
    assert.ok(q('#diary-entry-box') === box);
    assert.equal(box.value, 'Made-up words, not saved.');
    assert.equal(puts(world).length, 0, 'nothing was written');
  });
});

test('a day chosen in the month stands first, with the way back above it; back in the month the day has the focus and today its unsaved words', async () => {
  await withDom(async ({ mount, screen, settle, setValue, click, q, byText, w, world, act }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-entry-box'), 'Made-up words for today.');
    await act(async () => q(`button[data-day="${TODAY}"]`).dispatchEvent(new w.KeyboardEvent('keydown', { key: 'PageUp', bubbles: true })));
    await settle();
    const chosen = q('button[data-day][tabindex="0"]').dataset.day;
    await click(q(`button[data-day="${chosen}"]`));
    await settle();
    assert.equal(q('.journal-filename').textContent, `${chosen}.md`);
    const follows = (a, b) => !!(q(a).compareDocumentPosition(q(b)) & w.Node.DOCUMENT_POSITION_FOLLOWING);
    assert.ok(follows('[data-back-month]', '[data-diary-notes]') && follows('[data-diary-notes]', '[data-diary-on-this-day]'), 'way back, the day, then the rest');
    assert.ok(w.document.activeElement === q('[data-back-month]'), 'the way back has the focus');
    assert.ok(byText('button', 'Back to today'), 'and a way to today');
    const seen = [];
    w.Element.prototype.scrollIntoView = function () { seen.push(this.dataset.day); };
    await click(q('[data-back-month]'));
    await settle();
    assert.equal(w.document.activeElement.dataset.day, chosen);
    assert.deepEqual(seen, [chosen], 'the day he came from stays in view when the box above it has grown');
    assert.equal(q('#diary-entry-box').value, 'Made-up words for today.');
    assert.equal(puts(world).length, 0);
  });
});

test('when the day cannot be read the reason stands first, the month stays usable, and no box is offered', async () => {
  await withDom(async ({ mount, screen, settle, q, w }) => {
    const real = global.fetch;
    global.fetch = async (input, init) => (String(input).endsWith('/api/diary/file') ? json({ error: 'The Diary is locked.', code: 'diaryUnavailable' }, 503) : real(input, init));
    await mount(await screen());
    await settle();
    const alert = q('[data-diary-writing] [role=alert]');
    assert.ok(alert, 'said where the box would be');
    assert.ok(!q('#diary-entry-box'));
    assert.ok(alert.compareDocumentPosition(q('.journal-days')) & w.Node.DOCUMENT_POSITION_FOLLOWING);
  });
});

test('a chosen day: the file name stands under the date, and Edit of a first note without a time beside Notes and Whole page', async () => {
  const files = { [`Entries/${PAST}.md`]: `# ${PAST}\n\nMade-up words.\n\n## 09:15\n\nA made-up note.\n` };
  await withDom(async ({ mount, screen, settle, setValue, click, q, qa, byText, w, world }) => {
    await mount(await screen());
    await settle();
    await setValue(q('#diary-other-day'), PAST);
    await click(byText('button', 'Open day'));
    await settle();
    const name = q('.journal-filename');
    assert.equal(name.textContent, `${PAST}.md`);
    assert.equal(name.previousElementSibling?.tagName, 'H2', 'right under the date');
    const edits = qa('[data-diary-writing] button[aria-label^="Edit note"]');
    assert.deepEqual(edits.map((e) => e.getAttribute('aria-label')), ['Edit note 1', 'Edit note 2'], 'every note has its Edit, once');
    assert.ok(edits[0].parentElement === q('[data-diary-layout]').parentElement, 'the first one shares the row of the layout');
    assert.ok(edits[1].closest('[data-diary-note="1"]'), 'a note with a time keeps its own row');
    await click(edits[0]);
    await settle();
    const box = q('textarea[aria-label="Edit note 1"]');
    assert.equal(box.value, 'Made-up words.');
    assert.ok(w.document.activeElement === box, 'and the cursor is in it');
    assert.ok(!q('button[aria-label="Edit note 1"]'), 'no Edit while it is being edited');
    await click(byText('button', 'Cancel'));
    await click(byText('button', 'Whole page'));
    await settle();
    assert.ok(!q('button[aria-label^="Edit note"]'), 'the whole page has none');
    assert.equal(puts(world).length, 0);
  }, { files });
});

// ── A half-made note edit and the file (review of #4724) ────────────────────────────────────

const TODAY_FILE = `Entries/${TODAY}.md`;
const todayWith = (body) => ({ files: { [TODAY_FILE]: `# ${TODAY}\n\n${body}\n` } });
const openToday = async (d) => { await d.click(d.q(`button[data-day="${TODAY}"]`)); await d.settle(); };
/** Edit a note of today, leave it open, and go back to the month; `words`: what he typed into it. */
const leaveEditOpen = async (d, n, words) => {
  await d.mount(await d.screen()); await d.settle();
  await openToday(d);
  await d.click(d.q(`button[aria-label="Edit note ${n}"]`)); await d.settle();
  if (words) await d.setValue(d.q(`textarea[aria-label="Edit note ${n}"]`), words);
  await d.click(d.q('[data-back-month]')); await d.settle();
};
const writeInBox = async (d, body) => {
  await d.setValue(d.q('#diary-entry-box'), body);
  await d.click(d.byText('button', 'Save entry')); await d.settle();
};
const inFile = (d) => d.world.files[TODAY_FILE].content;

test('a note left open for editing never comes back over words saved in the box since', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 1);
    await writeInBox(d, 'Made-up first words. And NEWER made-up words.');
    await openToday(d);
    assert.ok(!d.q('textarea[aria-label="Edit note 1"]'), 'the old edit is not open');
    assert.ok(!d.byText('button', 'Save note'));
    assert.ok(!d.q('[data-diary-kept]'), 'he had typed nothing, so nothing is said');
    assert.equal(inFile(d), `# ${TODAY}\n\nMade-up first words. And NEWER made-up words.\n`);
  }, todayWith('Made-up first words.'));
});

test('his half-made words are shown beside the newer note, and as a new note they replace nothing', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 1, 'Made-up half of a thought.');
    await writeInBox(d, 'Made-up first words. And NEWER made-up words.');
    const before = puts(d.world).length;
    await openToday(d);
    assert.ok(!d.byText('button', 'Save note'), 'no way to save the old edit over it');
    assert.match(d.q('[data-diary-note="0"]').textContent, /NEWER/, 'the note as it is now');
    assert.match(d.q('[data-diary-kept]').textContent, /did not save it.*nothing was replaced.*Made-up half of a thought\./s);
    await d.click(d.byText('button', 'Put into a new note')); await d.settle();
    assert.ok(!d.q('[data-diary-kept]'));
    assert.equal(d.q('textarea[aria-label="New note"]').value, 'Made-up half of a thought.');
    assert.equal(puts(d.world).length, before, 'nothing is written before he adds it');
    await d.click(d.byText('button', 'Add note')); await d.settle();
    assert.match(inFile(d), /^# \S+\n\nMade-up first words\. And NEWER made-up words\.\n\n## \d\d:\d\d\n\nMade-up half of a thought\.\n$/);
  }, todayWith('Made-up first words.'));
});

test('a note put in before it: the edit does not land in another note', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 2, 'Made-up second, half changed.');
    const now = '## 08:00\n\nMade-up early note.\n\n## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second.';
    await writeInBox(d, now);
    await openToday(d);
    assert.ok(!d.byText('button', 'Save note'));
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up second, half changed\./);
    await d.click(d.byText('[data-diary-kept] button', 'Discard')); await d.settle();
    assert.ok(!d.q('[data-diary-kept]'));
    assert.equal(inFile(d), `# ${TODAY}\n\n${now}\n`);
  }, todayWith('## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second.'));
});

test('while its note is unchanged the half-made edit is still there after a look at the month, and saves into that note only', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 2, 'Made-up second, changed.');
    await writeInBox(d, '## 09:15\n\nMade-up first, longer.\n\n## 20:40\n\nMade-up second.');
    await openToday(d);
    assert.equal(d.q('textarea[aria-label="Edit note 2"]').value, 'Made-up second, changed.');
    assert.ok(!d.q('[data-diary-kept]'));
    await d.click(d.byText('button', 'Save note')); await d.settle();
    assert.equal(inFile(d), `# ${TODAY}\n\n## 09:15\n\nMade-up first, longer.\n\n## 20:40\n\nMade-up second, changed.\n`);
  }, todayWith('## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second.'));
});

test('the day changed in the whole page while a note edit was open: the same rule', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 1, 'Made-up old edit.');
    await openToday(d);
    await d.click(d.byText('button', 'Whole page'));
    await d.setValue(d.q('textarea[aria-label="Diary entry"]'), 'Made-up whole page, NEWER.');
    await d.click(d.byText('button', 'Save entry')); await d.settle();
    await d.click(d.byText('[data-diary-layout] button', 'Notes')); await d.settle();
    assert.ok(!d.byText('button', 'Save note'));
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up old edit\./);
    assert.equal(inFile(d), `# ${TODAY}\n\nMade-up whole page, NEWER.\n`);
  }, todayWith('Made-up first words.'));
});

test('a change made on another device while a note edit is open stops Save note, and his words stay', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 1, 'Made-up edit here.');
    await openToday(d);
    d.world.externalEdit(TODAY_FILE, `# ${TODAY}\n\nMade-up words from ELSEWHERE.\n`);
    await d.click(d.byText('button', 'Save note')); await d.settle();
    assert.equal(inFile(d), `# ${TODAY}\n\nMade-up words from ELSEWHERE.\n`, 'the file is as the other device left it');
    assert.ok(d.byText('button', 'Use the saved version') || d.byText('p', 'changed'), 'he is asked');
    assert.match(d.q('[data-diary-notes]').textContent, /Made-up edit here\./);
  }, todayWith('Made-up first words.'));
});

test('Edit on another note keeps the words of the first edit in sight', async () => {
  await withDom(async (d) => {
    await leaveEditOpen(d, 1, 'Made-up first, half changed.');
    await openToday(d);
    await d.click(d.q('button[aria-label="Edit note 2"]')); await d.settle();
    assert.equal(d.q('textarea[aria-label="Edit note 2"]').value, 'Made-up second.');
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up first, half changed\./);
    assert.equal(puts(d.world).length, 0);
  }, todayWith('## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second.'));
});

// ── A half-made note edit outlives another day, a reload and leaving the Diary ──────────────

const PAST_NOTES = { files: { [`Entries/${PAST}.md`]: `# ${PAST}\n\n## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second.\n` } };
const pastFile = (d) => d.world.files[`Entries/${PAST}.md`].content;
const noteEditKeyOf = async (day, user = 'u-test') => (await ssr('/src/v2/lib/diary-model.ts')).noteEditKey(user, day);
const openDay = async (d, day) => { await d.setValue(d.q('#diary-other-day'), day); await d.click(d.byText('button', 'Open day')); await d.settle(); };
/** A past day, its second note half changed. */
const halfChanged = async (d) => {
  await d.mount(await d.screen()); await d.settle();
  await openDay(d, PAST);
  await d.click(d.q('button[aria-label="Edit note 2"]')); await d.settle();
  await d.setValue(d.q('textarea[aria-label="Edit note 2"]'), 'Made-up second, half changed.');
};
const offered = (d) => d.qa('[role=note]').filter((n) => /You have unsaved writing for/.test(n.textContent));
const continueAndSave = async (d) => {
  assert.equal(offered(d).length, 1, 'the day is offered');
  await d.click(d.byText('button', 'Continue it')); await d.settle();
  assert.equal(d.q('textarea[aria-label="Edit note 2"]').value, 'Made-up second, half changed.');
  await d.click(d.byText('button', 'Save note')); await d.settle();
  assert.equal(pastFile(d), `# ${PAST}\n\n## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second, half changed.\n`);
  assert.equal(d.w.sessionStorage.length, 0, 'saved: nothing is left in the tab');
};

test('a half-changed note of a past day is offered in the month, comes back as an edit, and saves into that note', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    assert.ok(d.w.sessionStorage.getItem(await noteEditKeyOf(PAST)), 'kept as he types');
    assert.equal(d.w.localStorage.getItem(await noteEditKeyOf(PAST)), null, 'in this tab only');
    await d.click(d.q('[data-back-month]')); await d.settle();
    assert.equal(puts(d.world).length, 0);
    await continueAndSave(d);
  }, PAST_NOTES);
});

test('the same after a look at another day, a reload, and leaving the Diary', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await openDay(d, '2026-11-21');
    assert.equal(offered(d).length, 1, 'offered on the other day too');
    await d.unmount(); // the page is left or read again: only the tab's storage goes on
    await d.mount(await d.screen()); await d.settle();
    await continueAndSave(d);
  }, PAST_NOTES);
});

test('after a reload the edit is no edit any more when its note has changed: his words stand beside it, the file is untouched', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await d.unmount();
    const now = `# ${PAST}\n\n## 09:15\n\nMade-up first.\n\n## 20:40\n\nMade-up second, NEWER from elsewhere.\n`;
    d.world.externalEdit(`Entries/${PAST}.md`, now);
    await d.mount(await d.screen()); await d.settle();
    await d.click(d.byText('button', 'Continue it')); await d.settle();
    assert.ok(!d.byText('button', 'Save note'));
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up second, half changed\./);
    assert.match(d.q('[data-diary-note="1"]').textContent, /NEWER from elsewhere/);
    assert.equal(pastFile(d), now);
    await d.click(d.byText('[data-diary-kept] button', 'Discard')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 0, 'discarded: nothing is left in the tab');
    assert.equal(pastFile(d), now);
  }, PAST_NOTES);
});

test('words set aside outlive a reload as well', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await d.click(d.q('button[aria-label="Edit note 1"]')); await d.settle();
    await d.unmount();
    await d.mount(await d.screen()); await d.settle();
    await d.click(d.byText('button', 'Continue it')); await d.settle();
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up second, half changed\./);
    assert.equal(puts(d.world).length, 0);
  }, PAST_NOTES);
});

test('Cancel, and an Edit in which nothing was changed, leave nothing in the tab and offer nothing', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await d.click(d.byText('button', 'Cancel')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 0);
    await d.click(d.q('button[aria-label="Edit note 1"]')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 0);
    await d.click(d.q('[data-back-month]')); await d.settle();
    assert.equal(offered(d).length, 0);
  }, PAST_NOTES);
});

test('Discard in the month asks, then takes every unsaved word of that day, and never the file', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await d.setValue(d.q('textarea[aria-label="New note"]'), 'Made-up new note, not added.');
    const before = pastFile(d);
    await d.click(d.q('[data-back-month]')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 2);
    await d.click(d.byText('button', 'Discard')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 2, 'not before he says so');
    await d.click(d.byText('[role=alertdialog] button', 'Discard')); await d.settle();
    assert.equal(d.w.sessionStorage.length, 0);
    assert.equal(offered(d).length, 0);
    assert.equal(pastFile(d), before);
  }, PAST_NOTES);
});

test('a new note not added yet is offered too, also one of today, which the box of the month does not show', async () => {
  await withDom(async (d) => {
    await d.mount(await d.screen()); await d.settle();
    await openToday(d);
    await d.setValue(d.q('textarea[aria-label="New note"]'), 'Made-up new note, not added.');
    assert.equal(offered(d).length, 0, 'not while it is in front of him');
    await d.click(d.q('[data-back-month]')); await d.settle();
    assert.equal(offered(d).length, 1);
    assert.equal(offered(d)[0].querySelectorAll('button').length, 1, 'today is still open: there he discards what he sees');
    await d.click(d.byText('button', 'Continue it')); await d.settle();
    assert.equal(d.q('textarea[aria-label="New note"]').value, 'Made-up new note, not added.');
  }, todayWith('Made-up first words.'));
});

test('with Whole page chosen the kept words are shown there too, and lead back to the notes', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    await d.click(d.byText('[data-diary-layout] button', 'Whole page')); await d.settle();
    assert.match(d.q('[data-diary-kept]').textContent, /Made-up second, half changed\./);
    await d.click(d.byText('[data-diary-kept] button', 'Continue it')); await d.settle();
    assert.equal(d.q('textarea[aria-label="Edit note 2"]').value, 'Made-up second, half changed.');
    assert.ok(!d.q('[data-diary-kept]'));
  }, PAST_NOTES);
});

test('Save note that fails: the words are in the page draft, once, and still there after a reload', async () => {
  await withDom(async (d) => {
    await halfChanged(d);
    d.world.failNext = 'unsure';
    await d.click(d.byText('button', 'Save note')); await d.settle();
    await d.unmount();
    await d.mount(await d.screen()); await d.settle();
    await d.click(d.byText('button', 'Continue it')); await d.settle();
    assert.match(d.q('[data-diary-note="1"]').textContent, /Made-up second, half changed\./);
    assert.ok(!d.q('[data-diary-kept]') && !d.q('textarea[aria-label="Edit note 2"]'), 'not a second time');
  }, PAST_NOTES);
});

test('a damaged or foreign entry in the tab is no edit, and never stops the page', async () => {
  const m = await ssr('/src/v2/lib/diary-model.ts');
  const put = (v) => ({ getItem: () => v });
  for (const bad of [null, '', '{', 'null', '7', '{"edit":{"index":-1,"time":null,"from":"a","text":"b"},"aside":""}', '{"edit":{"index":0,"time":3,"from":"a","text":"b"}}', '{"edit":{"index":0,"time":null,"from":"a","text":"a"},"aside":" "}']) assert.equal(m.readNoteEdit(put(bad), 'u', PAST), null, String(bad));
  assert.deepEqual(m.readNoteEdit(put('{"edit":{"index":"x"},"aside":"Made-up words."}'), 'u', PAST), { edit: null, aside: 'Made-up words.' }, 'words set aside are not lost with a damaged edit');
  assert.equal(m.readNoteEdit({ getItem() { throw new Error('off'); } }, 'u', PAST), null);
  assert.doesNotThrow(() => m.writeNoteEdit({ setItem() { throw new Error('full'); }, removeItem() {} }, 'u', PAST, { edit: null, aside: 'x' }));
});

test('sign-out takes the half-changed note out of the tab, another account finds none, and the same account keeps its own', async () => {
  await withDom(async (d) => {
    const { claimDeviceState, clearDeviceState } = await ssr('/src/shared/account-device-state.ts');
    const words = () => [d.w.sessionStorage, d.w.localStorage].flatMap((s) => Array.from({ length: s.length }, (_, i) => s.getItem(s.key(i)))).filter((v) => /made-up/i.test(v)).length;
    await halfChanged(d);
    await d.setValue(d.q('textarea[aria-label="New note"]'), 'Made-up new note, not added.');
    await d.unmount();
    claimDeviceState('u-test');
    assert.equal(words(), 2, 'his own sign-in keeps them');
    claimDeviceState('u-other');
    assert.equal(words(), 0, 'nothing for the next account');
    claimDeviceState('u-test');
    await halfChanged(d);
    await d.unmount();
    assert.equal(words(), 1);
    clearDeviceState();
    assert.equal(words(), 0, 'nothing after sign-out');
  }, PAST_NOTES);
});
