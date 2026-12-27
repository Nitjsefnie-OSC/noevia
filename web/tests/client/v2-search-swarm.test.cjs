'use strict';
// What a day of use found wrong in the search and in Make: Enter opened a hit of the text before, a long text and an archived project "matched nothing",
// eight chats looked like all of them, "ü" from a Mac file name was not "ü", a task was not found by a word further down in its result, Make had a
// heading with nothing under it and counted "1 projects". jsdom through Vite SSR with a fetch stub; the browser proof is qa/v2-search-swarm.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const base = { goal: '', instructions: '', memories: [], chats: [], files: [], createdAt: 1, updatedAt: 1 };
const chat = (id, title, over = {}) => ({ id, title, createdAt: 1, updatedAt: 1, ...over });
const CHATS = '/api/chats/search?q=';
const FILES = '/api/workspace/search?q=';
const asked = (d, route) => d.requests.filter((r) => r.url.startsWith(route)).map((r) => decodeURIComponent(r.url.slice(route.length)));

async function open(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/api.ts')).resetProjectFileTextSearch();
  const { CommandPalette, openPalette } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(CommandPalette)));
  await d.settle(100);
  await d.act(async () => { openPalette(); });
  const field = () => d.q('[data-palette-input]');
  return { field, type: (text) => d.setValue(field(), text), key: (key) => d.act(async () => { field().dispatchEvent(new d.w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); }) };
}
const world = ({ projects = [], freeChats = [], chats = () => [], files = () => [], truncated = false } = {}) => (rel) => {
  if (rel === '/api/workspace') return { projects, freeChats };
  if (rel.startsWith(CHATS)) { const out = chats(decodeURIComponent(rel.slice(CHATS.length))); return Array.isArray(out) ? { chats: out, truncated } : out; }
  if (rel.startsWith(FILES)) return { files: files(decodeURIComponent(rel.slice(FILES.length))), truncated: false };
  return undefined;
};
const rows = (d, group) => d.qa(`[role="group"][aria-label="${group}"] [data-testid="palette-label"]`).map((n) => n.textContent);
const empty = (d) => d.q('.palette-empty')?.textContent ?? null;
const notes = (d) => d.qa('.palette-note').map((n) => n.textContent);

test('Enter right after a new text never opens a chat that was found for the old one', async () => {
  const handler = world({ freeChats: [chat('c1', 'Lighthouse story'), chat('c2', 'Repairs')], chats: (q) => (q === 'petrels' ? ['c1'] : q === 'bicycle gear' ? ['c2'] : []) });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type('petrels');
    await d.waitFor(() => rows(d, 'All chats').length === 1, { what: 'the chat found by its text' });
    await box.type('Bicycle gear');
    assert.deepEqual(rows(d, 'All chats'), [], 'the old hit is gone with the old text');
    assert.equal(empty(d), 'Searching…', 'and nothing is ruled out yet');
    await box.key('Enter');
    assert.equal(d.w.location.hash, '#/chat');
    await d.waitFor(() => rows(d, 'All chats').join() === 'Repairs', { what: 'the chat of the new text' });
    await box.key('Enter');
    assert.equal(d.w.location.hash, '#/chat/c2');
  });
});

test('more chats, projects and archived hits than fit: a last row says how many and lists them, by keyboard and by click', async () => {
  const many = (n, make) => Array.from({ length: n }, (_, i) => make(i + 1));
  const handler = world({
    freeChats: [...many(70, (i) => chat(`c${i}`, `Plan ${i}`)), ...many(5, (i) => chat(`a${i}`, `Plan old ${i}`, { archived: true }))],
    projects: many(5, (i) => ({ ...base, id: `p${i}`, name: `Plan house ${i}` })),
  });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type('plan');
    await d.waitFor(() => rows(d, 'All chats').length === 9, { what: 'eight chats and the row for the rest' });
    assert.equal(rows(d, 'All chats')[8], '62 more chats');
    assert.equal(rows(d, 'Projects')[4], '1 more project');
    assert.equal(rows(d, 'Archived')[4], '1 more archived');
    box.field().focus();
    for (let i = 0; i < 8; i++) await box.key('ArrowDown');
    await box.key('Enter');
    assert.ok(d.q('[data-palette]'), 'the box stays open');
    assert.equal(rows(d, 'All chats').length, 59);
    assert.equal(rows(d, 'All chats')[58], '12 more chats');
    assert.equal(d.q('[aria-selected="true"] [data-testid="palette-label"]').textContent, 'Plan 9', 'the first new one is chosen');
    await d.click(d.byText('[role="option"]', '12 more chats'));
    assert.equal(rows(d, 'All chats').length, 70);
    assert.equal(d.w.document.activeElement, box.field(), 'the keyboard stays in the field');
    await d.click(d.byText('[role="option"]', '1 more project'));
    assert.equal(rows(d, 'Projects').length, 5);
    await box.type('plan ');
    await box.type('pla');
    assert.equal(rows(d, 'All chats').length, 9, 'another text starts short again');
    assert.equal(d.w.location.hash, '#/chat');
  });
});

test('the server\'s own "truncated" is said: with hits there may be more, without any it is not "Nothing matches"', async () => {
  const handler = world({ freeChats: [chat('c1', 'One')], chats: (q) => (q === 'gull' ? ['c1'] : []), truncated: true });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type('gull');
    await d.waitFor(() => rows(d, 'All chats').length === 1, { what: 'the hit' });
    assert.deepEqual(notes(d), ['There may be more matches. Type more to narrow the search.']);
    await box.type('heron');
    await d.waitFor(() => /Nothing found for “heron”, but not everything could be searched\./.test(empty(d) ?? ''), { what: 'the honest line' });
    assert.deepEqual(notes(d), []);
  });
});

test('a search of the chats that failed is said, never "Nothing matches"', async () => {
  const handler = world({ freeChats: [chat('c1', 'Gulls')], chats: () => json({ error: 'no' }, 500) });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type('heron');
    await d.waitFor(() => empty(d) === 'The text in your chats could not be searched just now.', { what: 'the failure' });
    await box.type('gull');
    await d.waitFor(() => notes(d).length === 1, { what: 'the note under a hit by title' });
    assert.deepEqual(rows(d, 'All chats'), ['Gulls']);
  });
});

test('a text over 200 characters is searched by its beginning, and the box says so', async () => {
  const long = `${'Tide tables '.repeat(20)}`.trim();
  const start = long.toLowerCase().slice(0, 200).trimEnd();
  const handler = world({ freeChats: [chat('c1', 'One')], chats: (q) => (q === start ? ['c1'] : []) });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type(long);
    await d.waitFor(() => rows(d, 'All chats').length === 1, { what: 'the chat that holds the beginning' });
    assert.deepEqual(asked(d, CHATS), [start]);
    assert.deepEqual(notes(d), ['Your text is long. Only its first 200 characters were searched.']);
    await box.type('z'.repeat(240));
    await d.waitFor(() => empty(d) === 'Nothing matches the first 200 characters of your text.', { what: 'what was searched' });
  });
});

test('the query: at most 200 characters, never half a sign, one way to write an accent', async () => {
  const { searchQuery } = await server.ssrLoadModule('/src/shared/sidebar-search.ts');
  assert.deepEqual(searchQuery('  Gull '), { q: 'gull', cut: false });
  assert.deepEqual(searchQuery('a'.repeat(200)), { q: 'a'.repeat(200), cut: false });
  assert.deepEqual(searchQuery('a'.repeat(201)), { q: 'a'.repeat(200), cut: true });
  assert.deepEqual(searchQuery(`${'a'.repeat(199)}😀😀`), { q: 'a'.repeat(199), cut: true });
  assert.equal(searchQuery('Mu\u0308ller').q, 'm\u00fcller');
});

test('a letter with its accent beside it is the same letter: titles, projects, files, the Projects page, and what the server is asked', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  for (const [typed, stored] of [[two, one], [one, two]]) {
    const handler = world({ freeChats: [chat('c1', `${stored} trip`)], projects: [{ ...base, id: 'p1', name: `${stored} flat`, files: [{ name: `${stored}.md` }] }] });
    await withDom(server, { hash: '#/chat', handler }, async (d) => {
      const box = await open(d);
      await box.type(typed);
      await d.waitFor(() => asked(d, CHATS).length === 1, { what: 'the question to the server' });
      assert.deepEqual(asked(d, CHATS), ['z\u00fcrich']);
      assert.deepEqual([rows(d, 'All chats').length, rows(d, 'Projects').length, rows(d, 'Files in your projects').length], [1, 1, 1]);
      await d.click(d.q('[role="group"][aria-label="Files in your projects"] [role="option"]'));
      assert.equal(d.w.location.hash, `#/projects/p1/file/${encodeURIComponent(`${stored}.md`)}`, 'the file opens under the name it has');
    });
    const { splitProjects } = await server.ssrLoadModule('/src/v2/lib/projects-model.ts');
    assert.equal(splitProjects([{ ...base, id: 'p1', name: stored }, { ...base, id: 'p2', name: 'x', goal: stored }], typed).active.length, 2);
  }
});

test('archived projects and chats are found under "Archived"; text in archived projects\' files is not searched, and that is said', async () => {
  const handler = world({
    freeChats: [chat('c1', 'Heron count', { archived: true }), chat('c2', 'Old talk', { archived: true })],
    projects: [{ ...base, id: 'p1', name: 'Heron island', archived: true, files: [{ name: 'boats.md' }] }],
    chats: (q) => (q === 'gull' ? ['c2'] : []),
  });
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const box = await open(d);
    await box.type('heron');
    assert.deepEqual(rows(d, 'Archived'), ['Heron island', 'Heron count']);
    assert.deepEqual([rows(d, 'All chats'), rows(d, 'Projects')], [[], []], 'not among the others');
    await box.type('gull');
    await d.waitFor(() => rows(d, 'Archived').join() === 'Old talk', { what: 'an archived chat by its text' });
    await box.type('zzzz');
    await d.waitFor(() => empty(d) === 'Nothing matches “zzzz”', { what: 'the no-match line' });
    assert.deepEqual(notes(d), ['The text in files of archived projects is not searched.']);
    await box.type('boats');
    assert.deepEqual(rows(d, 'Archived'), ['Heron island'], 'by the name of a file in it');
    assert.equal(d.q('[data-testid="palette-excerpt"]').textContent, 'boats.md');
    await box.key('Enter');
    assert.equal(d.w.location.hash, '#/projects/p1');
  });
});

test('Tasks: a word anywhere in a result finds its task, and the row shows where', async () => {
  const { buildTasksPanelGroups } = await server.ssrLoadModule('/src/v2/surfaces/tasks-panel-model.ts');
  const run = (id, over = {}) => ({ id, title: `Task ${id}`, channel: 'general', state: 'done', elapsed: '1m', bucket: 'finished', archived: false, ...over });
  const runs = [run('story'), run('list'), run('away', { archived: true }), run('other')];
  const body = `First line.\nSecond line.\nThird line.\nThe keeper of ${'the old tower in the north of '.repeat(4)}Porthallow lit the lamp.`;
  const feed = [
    { id: 'f1', kind: 'update', runId: 'story', channel: 'general', when: '', title: 'Story', body },
    { id: 'f2', kind: 'briefing', runId: 'list', channel: 'general', when: '', title: 'List', points: ['a', 'b', 'c', 'Porthallow again'] },
    { id: 'f3', kind: 'update', runId: 'away', channel: 'general', when: '', title: 'Away', body },
  ];
  const find = (query) => buildTasksPanelGroups(runs, feed, { query });
  const g = find('porthallow');
  assert.deepEqual([g.important.map((i) => i.id), g.resolved.map((i) => i.id), g.archived.map((i) => i.id)], [['story', 'list'], [], ['away']]);
  assert.deepEqual(g.important[0].excerpt.lines.slice(0, 3), ['First line.', 'Second line.', 'Third line.']);
  assert.match(g.important[0].excerpt.lines[3], /^….{1,12}Porthallow lit the lamp\.$/);
  assert.equal(g.important[1].excerpt.lines[3], 'Porthallow again');
  assert.equal(find('second line').important[0].excerpt.lines.length, 3, 'a word that shows needs no extra line');
  assert.equal(find('').important[0].excerpt.lines.length, 3);
  assert.deepEqual(find('penzance').important, []);
});

async function make(d) {
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  d.w.ResizeObserver ||= globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  await d.mount(h(AreasProvider, null, h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(AgentsAvailabilityOverride, { value: { available: false, settled: true } }, h(MakeSurface)))))));
  await d.settle(200);
}
test('Make: no heading over nothing while searching, and one of a thing is counted as one', async () => {
  let chats = [chat('c1', 'One')];
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { codeHarness: true }, features: [] };
    if (rel === '/api/workspace') return { projects: [{ ...base, id: 'p1', name: 'Garden' }], freeChats: chats };
    if (rel.startsWith('/api/code/active')) return { tasks: [{ id: 't1', title: 'Verify backups', status: 'running', projectId: 'p1', projectName: 'Garden', updatedAt: Date.now() }], total: 1 };
    return undefined;
  };
  await withDom(server, { hash: '#/make', handler }, async (d) => {
    await make(d);
    await d.waitFor(() => d.q('[data-make-sandbox-row="t1"]'), { what: 'the running code task' });
    assert.match(d.text(), /1 chat · 1 project in your workspace/);
    await d.setValue(d.q('[data-make-search]'), 'lighthouse');
    assert.equal(d.q('[data-make-outputs]'), null, 'no heading without a row');
    await d.setValue(d.q('[data-make-search]'), 'verify');
    assert.ok(d.q('[data-make-outputs] [data-make-sandbox-row="t1"]'));
  });
  chats = [chat('c1', 'One'), chat('c2', 'Two')];
  await withDom(server, { hash: '#/make', handler }, async (d) => { await make(d); assert.match(d.text(), /2 chats · 1 project in your workspace/); });
});

test('a very long word wraps: the search box and the Projects page', () => {
  const read = (...p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src/v2', ...p), 'utf8');
  assert.match(read('tokens.css'), /\.palette-empty \{[^}]*overflow-wrap: anywhere/);
  assert.match(read('surfaces', 'Projects.tsx'), /<p className="[^"]*wrap-anywhere[^"]*">\{t\('projects\.lib\.noMatch'/);
});

test('every language has the new lines in its own words', () => {
  const dir = path.join(__dirname, '..', '..', 'src/v2/i18n/shell');
  for (const key of ['rail.moreArchived.other', 'rail.chatsFailed', 'rail.searchCut', 'rail.noMatchCut', 'rail.noMatchPart', 'rail.archivedFilesSkipped']) {
    const seen = new Set();
    for (const l of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) seen.add(new RegExp(`"${key.replace(/\./g, '\\.')}": "([^"]+)"`).exec(fs.readFileSync(path.join(dir, `${l}.ts`), 'utf8'))?.[1]);
    assert.ok(seen.size === 9 && !seen.has(undefined), key);
  }
});
