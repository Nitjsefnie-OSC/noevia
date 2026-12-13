'use strict';
// Slice 13g-d6: Linked storage folders management (browse, link, remove, refresh from storage).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('FilesCard lists linked folders, links a browsed storage folder, refreshes, and removes', async () => {
  const configs = [];
  let syncCalls = 0;
  let folders = ['QA/Docs'];
  const project = () => ({ id: 'p1', name: 'Test', goal: '', instructions: '', memories: [], files: [], sourceFolders: [...folders], routing: 'auto', chats: [] });
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [project()], freeChats: [] };
    if (rel === '/api/integrations/storage/files') {
      return { entries: [{ name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' }, { name: 'a.md', path: 'a.md', isDir: false, size: 12, ext: '.md' }] };
    }
    if (rel === '/api/projects/p1/config' && method === 'POST') {
      configs.push(body);
      if (Array.isArray(body.sourceFolders)) folders = [...body.sourceFolders];
      return { ok: true };
    }
    if (rel.startsWith('/api/projects/p1/sources/sync') && method === 'POST') {
      syncCalls++;
      return { files: [], skipped: [] };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: project() })));
    await d.waitFor(() => d.w.document.querySelector('[data-project-linked-folders]'));
    assert.match(d.w.document.body.textContent || '', /QA\/Docs/);

    // Refresh from storage
    const syncBtn = d.w.document.querySelector('[data-linked-folder-sync]');
    assert.ok(syncBtn, 'Refresh from storage button rendered');
    await d.click(syncBtn);
    await d.waitFor(() => syncCalls === 1);

    // Link a new folder via browser
    await d.click(d.w.document.querySelector('[data-linked-folder-add]'));
    await d.waitFor(() => d.w.document.querySelector('[data-browse-link="Notes"]'));
    await d.click(d.w.document.querySelector('[data-browse-link="Notes"]'));
    await d.waitFor(() => configs.length === 1);
    assert.deepEqual(configs[0], { sourceFolders: ['QA/Docs', 'Notes'] });

    // Remove existing folder
    const rmBtn = d.w.document.querySelector('[data-linked-folder-remove="QA/Docs"]');
    assert.ok(rmBtn);
    await d.click(rmBtn);
    await d.waitFor(() => configs.length === 2);
    assert.deepEqual(configs[1], { sourceFolders: [] });
  });
});
