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
