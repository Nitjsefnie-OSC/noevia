'use strict';
// A83 Piece A tests:
// (6) Nextcloud per-tool permissions (PUT /api/connectors/nextcloud/policy) reusing Google Drive's ToolPermissions component
// (7) Copy single files from connected storage into a project (POST /api/integrations/storage/file -> POST /api/projects/:id/config)
// (8) Create a new folder in the folder pickers (POST /api/integrations/storage/folder)
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function fresh(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  d.w.localStorage.clear();
}

// ── 1. Item 6: Nextcloud per-tool permissions ────────────────────────────────────────────────

test('Item 6: Nextcloud renders per-tool permissions using the same component as Drive and shows strictly what the server returns after saving', async () => {
  let nc = {
    id: 'nextcloud',
    name: 'Nextcloud',
    configured: true,
    state: 'connected',
    account: 'alex',
    baseUrl: 'https://cloud.example.invalid/remote.php/dav',
    message: '',
    boxes: [{ id: 'nextcloud-files', label: 'Nextcloud files', toolCount: 2 }],
    tools: [
      { name: 'nc_list', label: 'List folders', write: false, mode: 'allow' },
      { name: 'nc_write', label: 'Write file', write: true, mode: 'ask' },
    ],
  };
  let serverOverrideMode = null;
  let failStatus = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/connectors' && method === 'GET') {
      return { connectors: [{ id: 'gdrive', state: 'disconnected', email: null, tools: [], backup: null }, nc] };
    }
    if (rel === '/api/connectors/nextcloud/policy' && method === 'PUT') {
      if (failStatus) return json({ error: 'RAW_INTERNAL_ERROR_DO_NOT_SHOW' }, failStatus);
      const nextMode = serverOverrideMode || body.mode;
      nc = { ...nc, tools: nc.tools.map((t) => (body.tools.includes(t.name) ? { ...t, mode: nextMode } : t)) };
      return nc;
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { ConnectorsSection } = await d.ssr('/src/v2/shell/ConnectorsSection.tsx');
    await d.mount(d.React.createElement(ConnectorsSection));
    await d.settle();

    const card = d.q('[data-connector="nextcloud"]');
    assert.ok(card, 'Nextcloud card is rendered when configured');
    assert.match(card.textContent, /Connected as alex/);
    assert.match(card.textContent, /Nextcloud files \(2\)/);

    const toggle = [...card.querySelectorAll('button')].find((b) => /Choose what each tool may do/.test(b.textContent));
    assert.ok(toggle, 'Nextcloud has the same tool-permissions toggle');
    await d.click(toggle);

    // Write tool never offers Allow
    const writeGroup = [...card.querySelectorAll('[role="radiogroup"]')].find((g) => g.getAttribute('aria-label').includes('Write file'));
    assert.deepEqual([...writeGroup.querySelectorAll('[role="radio"]')].map((b) => b.textContent), ['Ask me first', 'Block']);

    // Read tool click sends PUT /api/connectors/nextcloud/policy and displays what server returns
    // Even if server decides a different mode than requested (e.g. 'ask' instead of 'block'), UI displays server truth
    serverOverrideMode = 'ask';
    const readGroup = [...card.querySelectorAll('[role="radiogroup"]')].find((g) => g.getAttribute('aria-label').includes('List folders'));
    await d.click([...readGroup.querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Block'));
    await d.settle();

    const put = d.requests.find((r) => r.url === '/api/connectors/nextcloud/policy' && r.method === 'PUT');
    assert.deepEqual(put.body, { tools: ['nc_list'], mode: 'block' });
    const askBtn = [...card.querySelectorAll('[role="radiogroup"]')].find((g) => g.getAttribute('aria-label').includes('List folders'))
      .querySelectorAll('[role="radio"]')[1];
    assert.equal(askBtn.getAttribute('aria-checked'), 'true', 'displays what server returned (ask), not what was clicked (block)');

    // 503 busy shows plain sentence and never raw server words
    serverOverrideMode = null;
    failStatus = 503;
    await d.click([...readGroup.querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Block'));
    await d.settle();
    const alert = card.querySelector('[role="alert"]');
    assert.ok(alert, 'error alert shown on 503');
    assert.match(alert.textContent, /still getting ready/);
    assert.ok(!alert.textContent.includes('RAW_INTERNAL_ERROR_DO_NOT_SHOW'), 'never shows raw server error');
  });
});

test('Item 6: Nextcloud disconnected, origin-blocked, and preparing states show plain sentences without raw server text', async () => {
  const cases = [
    { state: 'disconnected', account: null, baseUrl: null, boxes: [], tools: [{ name: 'nc_list', label: 'List', write: false, mode: 'ask' }], expect: /Connect your storage under Storage above/ },
    { state: 'error', account: 'alex', baseUrl: 'https://other.invalid/dav', boxes: [], tools: [], expect: /not on this server's allowed list/ },
    { state: 'error', account: null, baseUrl: null, boxes: [], tools: [], expect: /still getting ready/ },
  ];
  for (const nc of cases) {
    const handler = (rel) => {
      if (rel === '/api/connectors') {
        return { connectors: [{ id: 'gdrive', state: 'disconnected', email: null, tools: [], backup: null }, { id: 'nextcloud', configured: true, message: 'SECRET_RAW_MSG', ...nc }] };
      }
      return undefined;
    };
    await withDom(server, { handler }, async (d) => {
      await fresh(d);
      const { ConnectorsSection } = await d.ssr('/src/v2/shell/ConnectorsSection.tsx');
      await d.mount(d.React.createElement(ConnectorsSection));
      await d.settle();
      const card = d.q('[data-connector="nextcloud"]');
      assert.ok(card, `card shown for ${nc.state}`);
      assert.match(card.textContent, nc.expect);
      assert.ok(!card.textContent.includes('SECRET_RAW_MSG'), 'never leaks raw server message');
    });
  }
});

// ── 2. Item 7: Copy single files from connected storage into a project ───────────────────────

test('Item 7 pure rules: uniqueProjectFileName handles duplicates, RTL, odd chars, and >200-unit names without colliding', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');
  assert.equal(m.uniqueProjectFileName('notes.md', []), 'notes.md');
  assert.equal(m.uniqueProjectFileName('notes.md', ['notes.md']), 'notes (2).md');
  assert.equal(m.uniqueProjectFileName('notes.md', ['notes.md', 'notes (2).md']), 'notes (3).md');
  assert.equal(m.uniqueProjectFileName('מחשבות_2026.md', ['מחשבות_2026.md']), 'מחשבות_2026 (2).md');
  assert.equal(m.uniqueProjectFileName('weird <tag> & "q".txt', []), 'weird <tag> & "q".txt');

  // Very long name (> 200 UTF-16 units) must stay <= 200 units even when numbered (2), (3)
  const huge = `${'a'.repeat(230)}.md`;
  const first = m.uniqueProjectFileName(huge, []);
  const second = m.uniqueProjectFileName(huge, [first]);
  assert.ok(first.length <= 200, `first <= 200 (${first.length})`);
  assert.ok(second.length <= 200, `second <= 200 (${second.length})`);
  assert.notEqual(first, second, 'two huge names never collide after 200-unit truncation');
  assert.ok(second.endsWith(' (2).md'));

  assert.equal(m.isSupportedStorageFile({ name: 'a.md', ext: '.md', isDir: false }), true);
  assert.equal(m.isSupportedStorageFile({ name: 'pic.png', ext: '.png', isDir: false }), false);
  assert.equal(m.isSupportedStorageFile({ name: 'folder', ext: '', isDir: true }), false);
});

test('Item 7: partial copy failure says exactly which files are in and which are not, never touches storage, and handles same name twice + RTL + odd chars', async () => {
  let projectFiles = [{ name: 'existing.md', content: 'keep me' }, { name: 'linked/synced.md', source: 'linked', content: 'synced' }];
  const savedPayloads = [];
  const tree = {
    '': [
      { name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' },
      { name: 'readme.md', path: 'readme.md', isDir: false, size: 120, ext: '.md' },
      { name: 'מחשבות_2026.md', path: 'מחשבות_2026.md', isDir: false, size: 90, ext: '.md' },
      { name: 'photo.png', path: 'photo.png', isDir: false, size: 5000, ext: '.png' },
    ],
    'Notes': [
      { name: 'readme.md', path: 'Notes/readme.md', isDir: false, size: 140, ext: '.md' },
      { name: 'broken.txt', path: 'Notes/broken.txt', isDir: false, size: 80, ext: '.txt' },
    ],
  };
  const project = () => ({ id: 'p1', name: 'QA Project', goal: '', instructions: '', memories: [], files: [...projectFiles], sourceFolders: ['linked'], routing: 'auto', chats: [] });

  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [project()], freeChats: [] };
    if (rel === '/api/integrations/storage' && method === 'GET') {
      return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
    }
    if (rel.startsWith('/api/integrations/storage/files') && method === 'GET') {
      const sub = decodeURIComponent(rel.slice('/api/integrations/storage/files'.length)).replace(/^\/+/, '');
      return { entries: tree[sub] || [] };
    }
    if (rel === '/api/integrations/storage/file' && method === 'POST') {
      if (body.path === 'readme.md') return { name: 'readme.md', content: 'root readme', truncated: false };
      if (body.path === 'מחשבות_2026.md') return { name: 'מחשבות_2026.md', content: 'rtl text', truncated: true };
      if (body.path === 'Notes/readme.md') return { name: 'readme.md', content: 'notes readme', truncated: false };
      if (body.path === 'Notes/broken.txt') return json({ error: 'WebDAV returned 404' }, 404);
      return json({ error: 'WebDAV returned 404' }, 404);
    }
    if (rel === '/api/projects/p1/config' && method === 'POST') {
      savedPayloads.push(body);
      const fromFolders = projectFiles.filter((f) => f.source);
      const own = body.files.map((f) => {
        if (typeof f.content === 'string') return { name: f.name, content: f.content };
        return projectFiles.find((p0) => !p0.source && p0.name === f.name) || f;
      });
      projectFiles = [...fromFolders, ...own];
      return { ok: true };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: project() })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));

    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="readme.md"]'));

    // Unsupported binary file is disabled
    const pngBtn = d.q('[data-storage-copy-file="photo.png"]');
    assert.equal(pngBtn.disabled, true, 'non-text files cannot be selected');
    assert.match(pngBtn.textContent, /Text files only/);

    // Select root readme.md + RTL file, then navigate into Notes and select Notes/readme.md (same basename!) + Notes/broken.txt
    await d.click(d.q('[data-storage-copy-file="readme.md"]'));
    await d.click(d.q('[data-storage-copy-file="מחשבות_2026.md"]'));
    await d.click(d.q('[data-storage-copy-dir="Notes"]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="Notes/readme.md"]'));
    await d.click(d.q('[data-storage-copy-file="Notes/readme.md"]'));
    await d.click(d.q('[data-storage-copy-file="Notes/broken.txt"]'));

    assert.match(d.q('[data-storage-copy-submit]').textContent, /Copy 4 files/);
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-result]'));

    const inBox = d.q('[data-storage-copy-in]');
    const failBox = d.q('[data-storage-copy-failed]');
    assert.ok(inBox, 'copied list shown');
    assert.ok(failBox, 'failed list shown');
    assert.match(inBox.textContent, /Copied into this project \(3\)/);
    assert.match(inBox.textContent, /readme\.md/);
    assert.match(inBox.textContent, /readme \(2\)\.md/, 'same basename twice gets numbered copy');
    assert.match(inBox.textContent, /מחשבות_2026\.md/);
    assert.match(inBox.textContent, /Only the first part was copied/, 'truncated flag is reported');
    assert.match(failBox.textContent, /Not copied \(1\)/);
    assert.match(failBox.textContent, /broken\.txt/);
    assert.match(failBox.textContent, /no longer in storage/);
    assert.ok(!failBox.textContent.includes('WebDAV returned 404'), 'never shows raw server error');

    // Verify existing project file was preserved, and NO delete/write was ever sent to storage
    assert.ok(projectFiles.some((f) => f.name === 'existing.md'), 'existing own file preserved');
    assert.ok(projectFiles.some((f) => f.name === 'linked/synced.md'), 'linked folder file preserved');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/integrations/storage') && (r.method === 'DELETE' || r.method === 'PUT')).length, 0, 'storage is read-only');
  });
});

test('Item 7: local storage shows a clear plain sentence and no copy button', async () => {
  const project = { id: 'p1', name: 'Test', goal: '', instructions: '', memories: [], files: [], sourceFolders: [], routing: 'auto', chats: [] };
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
    if (rel === '/api/integrations/storage') return { kind: 'local', baseUrl: '', username: '', corpusRoot: '' };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-local]'));
    assert.match(d.q('[data-storage-copy-local]').textContent, /No external storage is connected/);
    assert.equal(d.q('[data-storage-copy-submit]'), null, 'no copy button when local');
  });
});

// ── 3. Item 8: Create a new folder in the folder picker ──────────────────────────────────────

test('Item 8: StorageFolder creates a new folder via POST /api/integrations/storage/folder, reloads from server, and handles existed/invalid/error states', async () => {
  const tree = {
    '': [{ name: 'Noevia', path: 'Noevia', isDir: true, size: null, ext: '' }],
    'Noevia': [{ name: 'Diary', path: 'Noevia/Diary', isDir: true, size: null, ext: '' }],
  };
  let failFolder = null;
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/integrations/storage/files') && method === 'GET') {
      const sub = decodeURIComponent(rel.slice('/api/integrations/storage/files'.length)).replace(/^\/+/, '');
      return { entries: tree[sub] || [] };
    }
    if (rel === '/api/integrations/storage/folder' && method === 'POST') {
      if (failFolder) return json({ error: failFolder.error }, failFolder.status);
      const clean = body.path.replace(/^\/+|\/+$/g, '');
      const parts = clean.split('/');
      const name = parts[parts.length - 1];
      const parent = parts.slice(0, -1).join('/');
      const list = tree[parent] || (tree[parent] = []);
      const existed = list.some((e) => e.name === name);
      if (!existed) list.push({ name, path: clean, isDir: true, size: null, ext: '' });
      return { path: clean, existed };
    }
    return undefined;
  };
  const storage = { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true };

  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { StorageFolder } = await d.ssr('/src/v2/shell/StorageFolder.tsx');
    await d.mount(d.React.createElement(StorageFolder, { storage, onSaved: () => {}, onCancel: () => {} }));
    await d.waitFor(() => d.q('[data-new-folder-open]'));

    // Reject slash client-side without hitting server
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'bad/name');
    await d.click(d.q('[data-new-folder-submit]'));
    assert.match(d.q('[data-new-folder-error]').textContent, /cannot be used/);
    assert.equal(d.requests.filter((r) => r.url === '/api/integrations/storage/folder').length, 0);

    // Create a new folder with RTL + odd chars inside Noevia
    await d.setValue(d.q('[data-new-folder-input]'), 'תיקייה <2027>');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => d.q('[data-new-folder-status]') && d.text().includes('תיקייה <2027>'));
    assert.match(d.q('[data-new-folder-status]').textContent, /Created “תיקייה <2027>”/);
    const createdReq = d.requests.find((r) => r.url === '/api/integrations/storage/folder');
    assert.deepEqual(createdReq.body, { path: 'Noevia/תיקייה <2027>' });

    // Creating an already-existing folder reports existed cleanly and overwrites nothing
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Diary');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => /already exists here/.test(d.q('[data-new-folder-status]')?.textContent || ''));
    assert.equal(tree.Noevia.filter((e) => e.name === 'Diary').length, 1, 'existing folder untouched');

    // Server busy 503 shows plain sentence
    failFolder = { status: 503, error: 'RAW_503_MSG' };
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Another');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => d.q('[data-new-folder-error]'));
    assert.match(d.q('[data-new-folder-error]').textContent, /busy right now/);
    assert.ok(!d.q('[data-new-folder-error]').textContent.includes('RAW_503_MSG'));
  });
});

test('Item 8: Project LinkedFoldersSection also supports New folder and Escape closes only the input, not the dialog', async () => {
  const tree = { '': [{ name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' }] };
  const project = { id: 'p1', name: 'Test', goal: '', instructions: '', memories: [], files: [], sourceFolders: [], routing: 'auto', chats: [] };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true };
    if (rel.startsWith('/api/integrations/storage/files')) return { entries: tree[''] };
    if (rel === '/api/integrations/storage/folder' && method === 'POST') {
      tree[''].push({ name: body.path, path: body.path, isDir: true, size: null, ext: '' });
      return { path: body.path, existed: false };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project })));
    await d.waitFor(() => d.q('[data-linked-folder-add]'));
    await d.click(d.q('[data-linked-folder-add]'));
    await d.waitFor(() => d.q('[data-new-folder-open]'));

    // Open New folder, press Escape -> closes only the inline form, dialog stays open
    await d.click(d.q('[data-new-folder-open]'));
    const input = d.q('[data-new-folder-input]');
    assert.ok(input);
    await d.act(() => {
      input.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    await d.settle();
    assert.equal(d.q('[data-new-folder-form]'), null, 'Escape closes inline form');
    assert.ok(d.q('[data-new-folder-open]'), 'dialog stays open');

    // Actually create a new folder and see it appear in the list ready to link
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Research 2027');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => d.q('[data-browse-link="Research 2027"]'));
    assert.match(d.q('[data-new-folder-status]').textContent, /Created “Research 2027”/);
  });
});
