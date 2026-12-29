'use strict';
// Slice 13e (Diary parity): E12 Files contents search, Templates in NewFileDialog, and Heading outline in DiaryFileEditor.
// Synthetic fixtures only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeHandler(files) {
  const writes = [];
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/diary/files')) {
      const u = new URL('http://x' + rel);
      const dir = u.searchParams.get('path') || '';
      const prefix = dir ? dir + '/' : '';
      const entries = new Map();
      for (const p of Object.keys(files)) {
        if (!p.startsWith(prefix)) continue;
        const rest = p.slice(prefix.length);
        if (!rest) continue;
        const slash = rest.indexOf('/');
        if (slash >= 0) {
          const name = rest.slice(0, slash);
          const dpath = prefix + name;
          if (!entries.has(dpath)) entries.set(dpath, { name, path: dpath, isDir: true });
        } else {
          entries.set(p, { name: rest, path: p, isDir: false });
        }
      }
      return { files: [...entries.values()] };
    }
    if (rel.startsWith('/api/diary/file')) {
      if (method === 'PUT') {
        const b = body;
        writes.push(b);
        files[b.path] = b.content;
        return { path: b.path, content: b.content, version: 'v2' };
      }
      const p = (body && body.path) || '';
      if (p in files) return { path: p, content: files[p], version: 'v1' };
      return { path: p, content: null, version: null };
    }
    return undefined;
  };
  return { handler, writes };
}

async function mountDiaryFiles(d) {
  const { invalidateFileListings } = await d.ssr('/src/shared/diary-workspace.ts');
  invalidateFileListings();
  const { DiaryFiles } = await d.ssr('/src/v2/surfaces/DiaryFiles.tsx');
  const storage = { health: { state: 'ok', status: { mode: 'managed', health: 'ok' } }, refresh: () => {} };
  await d.mount(d.React.createElement(DiaryFiles, { userId: 'u1', storage, active: true }));
  await d.settle(150);
}

test('E12: contents search finds text inside synthetic markdown files and opens the matching file', async () => {
  const files = {
    'Garden.md': '# Garden\n\nPlanting heirloom tomatoes in May.\n',
    'Notes/Recipes.md': '# Recipes\n\nSourdough starter notes.\n',
  };
  const { handler } = makeHandler(files);
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    const input = d.q('#diary-file-filter');
    assert.ok(input, 'filter input present');
    await d.setValue(input, 'sourdough');
    await d.waitFor(() => d.q('[data-diary-content-search]'), { what: 'Search inside files button', timeout: 2000 });
    await d.click(d.q('[data-diary-content-search]'));
    const hit = await d.waitFor(() => d.q('[data-diary-content-hit="Notes/Recipes.md"]'), { what: 'content search hit', timeout: 3000 });
    assert.match(hit.textContent, /Sourdough/i);
    await d.click(hit);
    await d.waitFor(() => d.q('textarea[aria-label]')?.value?.includes('Sourdough'), { what: 'opened matching file', timeout: 3000 });
  });
});

test('E12: NewFileDialog offers Templates/*.md and fills {{title}} when creating a file', async () => {
  const files = {
    'Garden.md': '# Garden\n',
    'Templates/Meeting.md': '# {{title}}\n\nDate: {{date}}\n\n## Agenda\n\n## Actions\n',
  };
  const { handler, writes } = makeHandler(files);
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    await d.click(d.byText('button', 'New file'));
    const sel = await d.waitFor(() => d.q('[data-diary-template-select]'), { what: 'template selector', timeout: 2500 });
    await d.setValue(d.q('#diary-new-name'), 'Weekly Sync');
    await d.act(async () => { sel.value = 'Templates/Meeting.md'; sel.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    await d.click(d.q('[role="dialog"] button[type="submit"]'));
    await d.waitFor(() => writes.length === 1, { what: 'file written', timeout: 2500 });
    assert.equal(writes[0].path, 'Weekly Sync.md');
    assert.match(writes[0].content, /^# Weekly Sync\n/);
    assert.match(writes[0].content, /## Agenda/);
  });
});

test('E12: DiaryFileEditor shows heading outline for multi-heading notes and jumps caret on click', async () => {
  const files = {
    'Plan.md': '# Plan\n\nIntro paragraph.\n\n## Milestones\n\nFirst step.\n\n## Risks\n\nWatch out.\n',
  };
  const { handler } = makeHandler(files);
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    await d.click(d.byText('nav button', 'Plan.md'));
    const outline = await d.waitFor(() => d.q('[data-diary-outline]'), { what: 'heading outline', timeout: 3000 });
    assert.match(outline.textContent, /Milestones/);
    assert.match(outline.textContent, /Risks/);
    const risksBtn = d.byText('[data-diary-outline] button', 'Risks');
    assert.ok(risksBtn, 'Risks heading button');
    await d.click(risksBtn);
    const ta = d.q('textarea');
    assert.equal(ta.selectionStart, files['Plan.md'].indexOf('## Risks'));
  });
});

test('File filters search only on request, combine tags and inclusive dates, and clear stale hits', async () => {
  const files = {
    '2026-11-01.md': 'Cedar #Walk',
    '2026-11-02.md': '---\ntags: [walk, field]\n---\nMaple',
    '2026-11-03.md': 'Cedar `#walk`',
    '2026-11-04.md': 'Cedar #walk',
    'Untitled.md': 'Cedar #walk',
  };
  const { handler, writes } = makeHandler(files);
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    const toggle = d.q('[data-diary-filters]');
    assert.ok(toggle);
    await d.click(toggle);
    const input = (id, value) => d.setValue(d.q('#diary-file-' + id), value);
    const reads = () => d.requests.filter((r) => r.url === '/api/diary/file').length;
    const results = async () => {
      await d.click(d.q('[data-diary-content-search]'));
      await d.waitFor(() => d.q('[data-diary-content-results]'), { what: 'filtered results', timeout: 3000 });
      return d.qa('[data-diary-content-hit]').map((el) => el.getAttribute('data-diary-content-hit'));
    };
    await input('tag', '#WALK');
    assert.equal(reads(), 0);
    assert.deepEqual(await results(), ['2026-11-01.md', '2026-11-02.md', '2026-11-04.md', 'Untitled.md']);
    await input('from', '2026-11-01');
    await input('to', '2026-11-03');
    assert.equal(d.q('[data-diary-content-results]'), null);
    const prior = reads();
    assert.deepEqual(await results(), ['2026-11-01.md', '2026-11-02.md']);
    assert.equal(reads() - prior, 3, 'excluded filenames are never read');
    await input('filter', 'cedar');
    assert.deepEqual(await results(), ['2026-11-01.md']);
    await input('filter', '');
    await input('tag', '');
    await input('from', '2026-11-03');
    assert.deepEqual(await results(), ['2026-11-03.md']);
    await d.click(d.q('[data-diary-clear-filters]'));
    assert.equal(d.q('#diary-file-from').value, '');
    assert.equal(d.q('#diary-file-to').value, '');
    assert.equal(d.q('[data-diary-content-results]'), null);
    assert.equal(d.q('[data-diary-content-search]'), null);
    assert.equal(writes.length, 0);
  });
});

test('A reversed date range or incomplete search never starts a file scan', async () => {
  const { handler } = makeHandler({ '2026-11-01.md': 'Cedar' });
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    await d.click(d.q('[data-diary-filters]'));
    await d.setValue(d.q('#diary-file-from'), '2026-11-02');
    await d.setValue(d.q('#diary-file-to'), '2026-11-01');
    assert.ok(d.q('[role=alert]'));
    assert.ok(d.q('[data-diary-content-search]').disabled);
    await d.setValue(d.q('#diary-file-to'), '');
    await d.setValue(d.q('#diary-file-filter'), 'x');
    assert.ok(d.q('[data-diary-content-search]').disabled);
    await d.setValue(d.q('#diary-file-filter'), '');
    assert.equal(d.q('[data-diary-content-search]').disabled, false);
    assert.ok(!d.requests.some((r) => r.url === '/api/diary/file'));
  });
});

test('the file filter and the [[ suggestions find a name with its accent beside the letter (#4704)', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  const { handler } = makeHandler({ [`${two}.md`]: '# A', [`${one} later.md`]: '# B', 'Other.md': '# C\n' });
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await mountDiaryFiles(d);
    const named = () => d.qa('nav[aria-label="Diary files"] button').map((b) => b.textContent.trim().normalize('NFC')).filter((x) => /\.md$/.test(x)).sort();
    assert.equal(named().length, 3);
    for (const typed of [two, one]) {
      await d.setValue(d.q('#diary-file-filter'), typed);
      await d.settle(60);
      assert.deepEqual(named(), [`${one} later.md`, `${one}.md`]);
    }
  });
});
