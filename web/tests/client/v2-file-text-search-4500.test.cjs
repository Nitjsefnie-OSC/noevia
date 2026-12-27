'use strict';
// sbstndalton/noevia#4500: the search box also finds project files by what is written in them (GET /api/workspace/search, #2953), and a file it
// finds opens in its project. It waits a moment, needs two characters, shows only the answer to the text that is there now, and asks a server
// without this search once. jsdom through Vite SSR with a fetch stub; the browser proof is qa/v2-file-text-search-4500.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const base = { goal: '', instructions: '', memories: [], chats: [], createdAt: 1, updatedAt: 1 };
const PROJECTS = [
  { ...base, id: 'p1', name: 'Kitchen', files: [{ name: 'dinner-plan.md', chars: 40 }, { name: 'lists/week 1.txt', chars: 60 }] },
  { ...base, id: 'p2', name: 'Put away', archived: true, files: [{ name: 'old.md', chars: 9 }] },
];
const hit = (name, excerpt, projectId = 'p1') => ({ projectId, name, excerpt });
const PATH = '/api/workspace/search?q=';
const GROUP = '[role="group"][aria-label="Files in your projects"]';

async function open(d, answer) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/api.ts')).resetProjectFileTextSearch();
  const { CommandPalette, openPalette } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(CommandPalette)));
  await d.settle(100);
  await d.act(async () => { openPalette(); });
  return { type: (text) => d.setValue(d.q('[data-palette-input]'), text), asked: () => d.requests.filter((r) => r.url.startsWith(PATH)).map((r) => decodeURIComponent(r.url.slice(PATH.length))), answer };
}
const handler = (search) => (rel) => {
  if (rel === '/api/workspace') return { projects: PROJECTS, freeChats: [] };
  if (rel.startsWith('/api/chats/search')) return { chats: [], truncated: false };
  if (rel.startsWith(PATH)) return search(decodeURIComponent(rel.slice(PATH.length)));
  return undefined;
};
const rows = (d) => d.qa(`${GROUP} [role="option"]`).map((r) => [r.querySelector('[data-testid="palette-label"]').textContent, r.querySelector('[data-testid="palette-hint"]').textContent, r.querySelector('[data-testid="palette-excerpt"]')?.textContent ?? null]);

test('a file is found by its text, once, with its project and the words around the match; the pick opens that file', async () => {
  const search = () => ({ files: [hit('dinner-plan.md', 'soup for dinner'), hit('lists/week 1.txt', '…buy <b>beans</b> for Dinner on Friday…'), hit('old.md', 'dinner', 'p2'), hit('x.md', 'dinner', 'gone')], truncated: true });
  await withDom(server, { handler: handler(search) }, async (d) => {
    const box = await open(d);
    await box.type('Dinner');
    await d.waitFor(() => rows(d).length === 2, { what: 'the file found by its text' });
    assert.deepEqual(rows(d), [['dinner-plan.md', 'Kitchen', 'soup for dinner'], ['lists/week 1.txt', 'Kitchen', '…buy <b>beans</b> for Dinner on Friday…']],
      'the name match first, each file once, nothing from an archived or unknown project, the text as text');
    assert.deepEqual(d.qa(`${GROUP} mark`).map((m) => m.textContent), ['dinner', 'Dinner']);
    assert.equal(d.q(`${GROUP} b`), null, 'markup in a file is never drawn');
    assert.match(d.text(), /There may be more matches\. Type more to narrow the search\./);
    await d.click(d.qa(`${GROUP} [role="option"]`)[1]);
    assert.equal(d.w.location.hash, '#/projects/p1/file/lists%2Fweek%201.txt');
    assert.equal(d.q('[data-palette]'), null, 'the box closes');
  });
});

test('one question for a pause in typing, none for one character, the beginning of an over-long text, and an old answer is never shown', async () => {
  const waiting = {};
  const search = (q) => new Promise((resolve) => { waiting[q] = (files) => resolve(json({ files, truncated: false })); });
  await withDom(server, { handler: handler(search) }, async (d) => {
    const box = await open(d);
    await box.type('b'); await d.settle(400);
    assert.deepEqual(box.asked(), []);
    await box.type('x'.repeat(201)); await d.settle(400);
    assert.deepEqual(box.asked().splice(0), ['x'.repeat(200)], 'the server takes 200 characters');
    await box.type('be'); await d.settle(60); await box.type('bean');
    await d.waitFor(() => waiting.bean, { what: 'the first question' });
    assert.deepEqual(box.asked().slice(1), ['bean'], 'only the text the person paused on');
    assert.match(d.text(), /Searching…/);
    assert.doesNotMatch(d.text(), /Nothing matches/, 'nothing is ruled out while the files are still read');
    await box.type('beans and');
    await d.waitFor(() => waiting['beans and'], { what: 'the second question' });
    await d.act(async () => { waiting.bean([hit('lists/week 1.txt', 'old answer')]); });
    await d.settle(60);
    assert.doesNotMatch(d.text(), /old answer/);
    await d.act(async () => { waiting['beans and']([hit('lists/week 1.txt', 'beans and rice')]); });
    await d.waitFor(() => rows(d).length === 1, { what: 'the answer to the text that is there' });
    assert.deepEqual(rows(d), [['lists/week 1.txt', 'Kitchen', 'beans and rice']]);
  });
});

test('a server without this search is asked once and leaves the names; a failure says so', async () => {
  let status = 500;
  await withDom(server, { handler: handler(() => json({ error: 'no' }, status)) }, async (d) => {
    const box = await open(d);
    await box.type('beans');
    await d.waitFor(() => /Nothing found for “beans”, but not everything could be searched/.test(d.text()), { what: 'the no-match line' });
    assert.doesNotMatch(d.text(), /Nothing matches/);
    assert.match(d.text(), /The text in your files could not be searched just now\./, 'a failure is not the same as nothing found');
    status = 404;
    await box.type('dinner');
    await d.waitFor(() => box.asked().length === 2, { what: 'the next question' });
    await d.settle(60);
    assert.deepEqual(rows(d), [['dinner-plan.md', 'Kitchen', null]]);
    await box.type('beans again'); await d.settle(500);
    assert.deepEqual(box.asked(), ['beans', 'dinner'], 'not asked again after the 404');
    assert.match(d.text(), /Nothing matches “beans again”/);
    assert.doesNotMatch(d.text(), /could not be searched/, 'a server without it has not failed');
  });
});

test('a list that is cut says that there may be more, also when only this page cut it', async () => {
  for (const [n, says] of [[20, false], [21, true]]) {
    const files = Array.from({ length: n }, (_, i) => hit(`week ${i}.txt`, 'beans and rice'));
    await withDom(server, { handler: handler(() => json({ files, truncated: false })) }, async (d) => {
      const box = await open(d);
      await box.type('beans');
      await d.waitFor(() => rows(d).length === 20, { what: 'the files' });
      assert.equal(/There may be more matches/.test(d.text()), says, `${n} files`);
    });
  }
});

async function project(d, hash) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ProjectsSurface } = await d.ssr('/src/v2/surfaces/Projects.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  d.w.location.hash = hash;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(ProjectsSurface))));
}
const texts = (rel) => (rel === '/api/workspace' ? { projects: [{ ...PROJECTS[0], files: [...PROJECTS[0].files, { name: 'scan.pdf', attachment: { state: 'stored', group: 'Documents', bytes: 9 } }] }], freeChats: [] }
  : rel === '/api/projects/p1/sources/text?name=lists%2Fweek%201.txt' ? { content: 'beans and rice' } : undefined);

test('the address of a file opens it in its project; closing it leaves the project', async () => {
  await withDom(server, { handler: texts }, async (d) => {
    await project(d, '#/projects/p1/file/lists%2Fweek%201.txt');
    await d.waitFor(() => /beans and rice/.test(d.q('[data-preview-text]')?.textContent ?? ''), { what: 'the text of the file' });
    assert.match(d.q('[role="dialog"]').textContent, /week 1\.txt/);
    await d.click(d.q('[role="dialog"] [data-slot="dialog-close"]'));
    await d.waitFor(() => !d.q('[data-preview-text]'), { what: 'the file to close' });
    assert.equal(d.w.location.hash, '#/projects/p1');
  });
  for (const gone of ['gone.md', 'scan.pdf']) {
    await withDom(server, { handler: texts }, async (d) => {
      await project(d, `#/projects/p1/file/${gone}`);
      await d.waitFor(() => d.w.location.hash === '#/projects/p1', { what: `${gone}: the plain project page` });
      assert.equal(d.q('[role="dialog"]'), null);
    });
  }
});

test('every language has the new lines', () => {
  const dir = path.join(__dirname, '..', '..', 'src/v2/i18n/shell');
  const seen = new Set();
  for (const l of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const words = fs.readFileSync(path.join(dir, `${l}.ts`), 'utf8');
    assert.match(words, /"rail\.filesFailed": "[^"]+"/, l);
    const m = /"rail\.filesTruncated": "([^"]+)"/.exec(words);
    assert.ok(m, l); seen.add(m[1]);
  }
  assert.equal(seen.size, 9, 'each in its own words');
});
