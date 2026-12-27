'use strict';
// A83 Piece A tests (including all 10 reviewer adversarial attacks):
// (6) Nextcloud per-tool permissions (PUT /api/connectors/nextcloud/policy) reusing Google Drive's ToolPermissions component
// (7) Copy single files from connected storage into a project via additive POST /api/projects/:id/upload
//     (uploadProjectFile + uploadUnderFreeName; never sends project.files back; long-file warning + localized first-part name;
//      untrusted names; Done + Try again; Stop + unmount abort; two-tab concurrent add/rename/delete)
// (8) Create a new folder in the folder pickers (POST /api/integrations/storage/folder; allow-list webdav/nextcloud only;
//     bidi/control/500-char/403/offline handling; double-submit guard; Escape scoped to inline form)
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const sha256Buf = (buf) => crypto.createHash('sha256').update(buf).digest('hex');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function fresh(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  d.w.localStorage.clear();
}

/** In-memory simulation of Rust POST /api/projects/:id/upload with case-insensitive 409 sourceExists and source cap. */
function makeUploadServer(projectFilesRef, { folder = 'QA/Projects/p1', maxSources = 1000, serverRename = null, omitName = false } = {}) {
  const uploads = [];
  const upload = async (projectId, body) => {
    uploads.push({ projectId, name: body.name, dataBase64: body.dataBase64 });
    const list = projectFilesRef.files;
    if (list.length >= maxSources) {
      throw Object.assign(new Error('This project has reached the source limit.'), { status: 400 });
    }
    const collision = list.some((f) => (!f.source || f.source === folder) && (f.name.split('/').pop() || f.name).toLowerCase() === body.name.toLowerCase());
    if (collision) {
      throw Object.assign(new Error('A source with that name already exists.'), { status: 409, code: 'sourceExists' });
    }
    const finalName = serverRename ? serverRename(body.name) : body.name;
    const storedPath = `${folder}/Text/${finalName}`;
    const rawBuf = Buffer.from(body.dataBase64 || '', 'base64');
    const bytes = rawBuf.length;
    const shaId = sha256Buf(rawBuf);
    projectFilesRef.projectFolder = folder;
    list.push({ name: storedPath, source: folder, attachment: { id: shaId, bytes, group: 'Text', state: 'extracted' } });
    if (omitName) return { bytes };
    return { name: finalName, path: storedPath, bytes, attachment: { state: 'extracted', group: 'Text' } };
  };
  return { upload, uploads, plan: async () => { throw new Error('unused'); } };
}

// ── 1. Item 6: Nextcloud per-tool permissions (Attack 9 included) ────────────────────────────

test('Item 6 (Attack 9): Nextcloud renders per-tool permissions using Drive component, shows server truth, guards double-click, and never leaks raw errors', async () => {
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
  let holdPut = null;

  const handler = (rel, method, body) => {
    if (rel === '/api/connectors' && method === 'GET') {
      return { connectors: [{ id: 'gdrive', state: 'disconnected', email: null, tools: [], backup: null }, nc] };
    }
    if (rel === '/api/connectors/nextcloud/policy' && method === 'PUT') {
      const finish = () => {
        if (failStatus) return json({ error: 'RAW_INTERNAL_ERROR_DO_NOT_SHOW' }, failStatus);
        const nextMode = serverOverrideMode || body.mode;
        nc = { ...nc, tools: nc.tools.map((t) => (body.tools.includes(t.name) ? { ...t, mode: nextMode } : t)) };
        return nc;
      };
      if (holdPut) return new Promise((resolve) => { holdPut.push(() => resolve(json(finish()))); });
      return finish();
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
    const readGroup = () => [...card.querySelectorAll('[role="radiogroup"]')].find((g) => g.getAttribute('aria-label').includes('List folders'));
    await d.click([...readGroup().querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Block'));
    await d.settle();

    const put = d.requests.find((r) => r.url === '/api/connectors/nextcloud/policy' && r.method === 'PUT');
    assert.deepEqual(put.body, { tools: ['nc_list'], mode: 'block' });
    assert.equal(readGroup().querySelectorAll('[role="radio"]')[1].getAttribute('aria-checked'), 'true', 'displays server-returned mode (ask), not clicked mode (block)');

    // Double-click while PUT is in flight sends only 1 PUT
    serverOverrideMode = null;
    holdPut = [];
    const blockBtn = [...readGroup().querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Block');
    await d.act(() => { blockBtn.click(); blockBtn.click(); });
    assert.equal(holdPut.length, 1, 'double-click while saving only fires one PUT');
    holdPut.shift()();
    holdPut = null;
    await d.settle();
    assert.equal(readGroup().querySelectorAll('[role="radio"]')[2].getAttribute('aria-checked'), 'true');

    // 503 busy shows plain sentence and never raw server words, and does NOT mutate checked radio
    failStatus = 503;
    await d.click([...readGroup().querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Allow'));
    await d.settle();
    const alert = card.querySelector('[role="alert"]');
    assert.ok(alert, 'error alert shown on 503');
    assert.match(alert.textContent, /still getting ready/);
    assert.ok(!alert.textContent.includes('RAW_INTERNAL_ERROR_DO_NOT_SHOW'), 'never shows raw server error');
    assert.equal(readGroup().querySelectorAll('[role="radio"]')[2].getAttribute('aria-checked'), 'true', 'mode unchanged after 503 failure');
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

// ── 2. Item 7: Untrusted names, truncation, and offline wording (Attacks 4, 5, 8) ────────────

test('Item 7 pure rules (Attacks 4 & 5): strips bidi/control marks, rejects . and .., never splits UTF-16 surrogate pairs, treats case-only duplicates as same name, tags truncated files', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');
  const cm = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');

  // Basic + RTL + odd chars
  assert.equal(m.uniqueProjectFileName('notes.md', []), 'notes.md');
  assert.equal(m.uniqueProjectFileName('notes.md', ['notes.md']), 'notes (2).md');
  assert.equal(m.uniqueProjectFileName('notes.md', ['notes.md', 'notes (2).md']), 'notes (3).md');
  assert.equal(m.uniqueProjectFileName('מחשבות_2026.md', ['מחשבות_2026.md']), 'מחשבות_2026 (2).md');
  assert.equal(m.uniqueProjectFileName('weird <tag> & "q".txt', []), 'weird <tag> & "q".txt');

  // Attack 5a: Bidi RLO/isolate/mark and C1 control characters stripped from file names & rejected in folder names
  const spoofed = 'invoice\u202Etxt.sh';
  assert.equal(m.uniqueProjectFileName(spoofed, []), 'invoicetxt.sh', 'RLO U+202E removed');
  assert.equal(m.uniqueProjectFileName('a\u2066b\u2069c\u200Ed\u061Ce\u0085f\u009Fg.txt', []), 'abcdefg.txt', 'all bidi and C1 controls removed');
  assert.ok(cm.validateFolderName('dir\u202Ename'), 'validateFolderName rejects bidi RLO');
  assert.ok(cm.validateFolderName('dir\u0085name'), 'validateFolderName rejects C1 control');

  // Attack 5b: "." and ".." never pass through
  assert.equal(m.uniqueProjectFileName('.', []), 'file.txt');
  assert.equal(m.uniqueProjectFileName('..', []), 'file.txt');
  assert.equal(m.uniqueProjectFileName('../..', []), 'file.txt');
  assert.equal(m.uniqueProjectFileName('  \u202E..\u202C  ', []), 'file.txt');

  // Attack 5c: UTF-16 surrogate pair at 200-unit boundary is never split into a lone high surrogate
  const emojiEdge = `${'a'.repeat(195)}😀.txt`; // 195 + 2 + 4 = 201 UTF-16 units
  const safe = m.uniqueProjectFileName(emojiEdge, []);
  assert.ok(safe.length <= 200, `safe <= 200 (${safe.length})`);
  for (let i = 0; i < safe.length; i++) {
    const code = safe.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = safe.charCodeAt(i + 1);
      assert.ok(next >= 0xdc00 && next <= 0xdfff, `no lone high surrogate at index ${i}`);
      i += 1;
    } else {
      assert.ok(!(code >= 0xdc00 && code <= 0xdfff), `no lone low surrogate at index ${i}`);
    }
  }
  const safe2 = m.uniqueProjectFileName(emojiEdge, [safe]);
  assert.ok(safe2.length <= 200);
  assert.notEqual(safe2, safe);

  // Attack 5d: Case-only duplicates count as the same name (in both directions)
  assert.equal(m.uniqueProjectFileName('Notes.md', ['notes.md']), 'Notes (2).md');
  assert.equal(m.uniqueProjectFileName('notes.md', ['NOTES.MD']), 'notes (2).md');
  assert.equal(m.uniqueProjectFileName('README.MD', ['readme.md', 'README (2).md']), 'README (3).MD');

  // Attack 4: Truncated long files carry "(first part)" in name (in any language) and stay <= 200 units
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 950000 }), 'truncated');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 350000 }), 'maybe');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 1200 }), 'none');
  assert.equal(m.uniqueProjectFileName('big-log.txt', [], { truncated: true, firstPartTag: 'first part' }), 'big-log (first part).txt');
  assert.equal(m.uniqueProjectFileName('big-log.txt', [], { truncated: true, firstPartTag: 'erster Teil' }), 'big-log (erster Teil).txt');
  assert.equal(m.uniqueProjectFileName('big-log.txt', ['big-log (first part).txt'], { truncated: true, firstPartTag: 'first part' }), 'big-log (first part) (2).txt');

  // Smaller note: 500-char combined folder path rejected client-side
  const deepParent = `${'p'.repeat(180)}/${'q'.repeat(180)}`;
  assert.ok(cm.validateFolderName('r'.repeat(150), deepParent), 'combined path > 500 units rejected');
  assert.equal(cm.validateFolderName('short', 'a/b'), null);

  // Attack 8 / smaller notes: browser offline messages + MKCOL 403 wording
  for (const msg of ['Failed to fetch', 'Load failed', 'NetworkError when attempting to fetch resource.', 'fetch failed']) {
    assert.match(cm.storageProblem(new Error(msg), 'createFolder'), /could not be reached|unreachable/i, `folder offline: ${msg}`);
    assert.match(m.storageReadProblem(new Error(msg)), /could not be reached|connection/i, `read offline: ${msg}`);
  }
  assert.match(cm.storageProblem({ status: 502, message: 'could not create "a/b" (403)' }, 'createFolder'), /permission to create a folder here/i);
});

// ── 3. Attacks 1 & 2: Two-tab race (add, rename, delete meanwhile) + server cap + server-given name ──

test('Item 7 (Attacks 1 & 2): copies via POST /upload only (never /config), preserves second tab adds/renames/deletes, uses server name, and reports cap refusals as Not copied', async () => {
  const serverState = {
    projectFolder: 'QA/Projects/p1',
    files: [
      { name: 'QA/Projects/p1/Text/existing.md', source: 'QA/Projects/p1', attachment: { bytes: 20, group: 'Text', state: 'extracted' } },
      { name: 'QA/Projects/p1/Text/old.md', source: 'QA/Projects/p1', attachment: { bytes: 10, group: 'Text', state: 'extracted' } },
      { name: 'linked/synced.md', source: 'linked', content: 'synced' },
    ],
  };
  let tabBMutated = false;
  let configPosts = 0;
  let workspaceRefreshes = 0;
  const uploadSrv = makeUploadServer(serverState, {
    // Simulate server returning its own normalized name for one file
    serverRename: (n) => (n === 'server-pick.txt' ? 'server-pick-normalized.txt' : n),
  });

  const tree = {
    '': [
      { name: 'readme.md', path: 'readme.md', isDir: false, size: 120, ext: '.md' },
      { name: 'server-pick.txt', path: 'server-pick.txt', isDir: false, size: 60, ext: '.txt' },
    ],
  };
  const projectSnapshot = () => ({
    id: 'p1', name: 'QA Project', goal: '', instructions: '', memories: [],
    projectFolder: serverState.projectFolder,
    files: serverState.files.map((f) => ({ ...f })),
    sourceFolders: ['linked'], routing: 'auto', chats: [],
  });

  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') { workspaceRefreshes++; return { projects: [projectSnapshot()], freeChats: [] }; }
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
    if (rel.startsWith('/api/integrations/storage/files')) return { entries: tree[''] };
    if (rel === '/api/integrations/storage/file' && method === 'POST') {
      // Simulate Tab B adding a new file, adding a same-named readme.md, renaming existing.md, and deleting old.md WHILE Tab A is copying!
      if (!tabBMutated) {
        tabBMutated = true;
        serverState.files = serverState.files.filter((f) => !f.name.endsWith('/old.md'));
        for (const f of serverState.files) {
          if (f.name.endsWith('/existing.md')) f.name = 'QA/Projects/p1/Text/existing-renamed-by-tab-b.md';
        }
        serverState.files.push({ name: 'QA/Projects/p1/Text/tab-b-only.md', source: 'QA/Projects/p1', attachment: { bytes: 50, group: 'Text', state: 'extracted' } });
        serverState.files.push({ name: 'QA/Projects/p1/Text/readme.md', source: 'QA/Projects/p1', attachment: { bytes: 99, group: 'Text', state: 'extracted' } });
      }
      return { name: body.path, content: `content of ${body.path}`, truncated: false };
    }
    if (rel === '/api/projects/p1/config' && method === 'POST') {
      configPosts++;
      return { ok: true };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    // Tab A mounts with the STALE snapshot from before Tab B's edits
    const staleProject = projectSnapshot();
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: staleProject, api: uploadSrv })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    const refreshesBefore = workspaceRefreshes;

    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="readme.md"]'));
    await d.click(d.q('[data-storage-copy-file="readme.md"]'));
    await d.click(d.q('[data-storage-copy-file="server-pick.txt"]'));
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-result]'));

    // ZERO calls to /config!
    assert.equal(configPosts, 0, 'never sends project.files back via POST /config');
    // Tab B's files are 100% intact (add, rename, delete respected, readme.md NOT overwritten)
    const names = serverState.files.map((f) => f.name.split('/').pop());
    assert.ok(names.includes('tab-b-only.md'), 'Tab B new file preserved');
    assert.ok(names.includes('existing-renamed-by-tab-b.md'), 'Tab B rename preserved');
    assert.ok(!names.includes('old.md'), 'Tab B delete preserved (not resurrected)');
    assert.ok(names.includes('readme.md'), 'Tab B readme.md kept');
    assert.ok(names.includes('readme (2).md'), 'Tab A readme uploaded as readme (2).md after server 409 sourceExists');
    assert.ok(names.includes('server-pick-normalized.txt'), 'server-normalized file stored');

    // UI "Copied" shows strictly the names the server gave
    const inBox = d.q('[data-storage-copy-in]');
    assert.match(inBox.textContent, /readme \(2\)\.md/);
    assert.match(inBox.textContent, /server-pick-normalized\.txt/);
    assert.ok(workspaceRefreshes > refreshesBefore, 'reloads project from server after copying');
  });

  // Server at source cap (Attack 2) or omitting confirmed name must NEVER say "Copied"
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');
  const fullState = { projectFolder: 'QA/Projects/p1', files: [{ name: 'QA/Projects/p1/Text/a.md', source: 'QA/Projects/p1' }] };
  const fullApi = makeUploadServer(fullState, { maxSources: 1 });
  const capRes = await m.copyStorageFilesToProject({
    project: { id: 'p1', files: fullState.files, projectFolder: fullState.projectFolder },
    selected: [{ path: 'b.md', name: 'b.md' }],
    readFile: async () => ({ name: 'b.md', content: 'hi', truncated: false }),
    uploadFile: fullApi.upload,
  });
  assert.equal(capRes.copied.length, 0, 'at cap: not falsely marked Copied');
  assert.equal(capRes.notCopied.length, 1);
  assert.match(capRes.notCopied[0].reason, /file limit/i);

  const emptyRespApi = makeUploadServer({ projectFolder: 'QA/Projects/p1', files: [] }, { omitName: true });
  const noNameRes = await m.copyStorageFilesToProject({
    project: { id: 'p1', files: [], projectFolder: 'QA/Projects/p1' },
    selected: [{ path: 'c.md', name: 'c.md' }],
    readFile: async () => ({ name: 'c.md', content: 'hi', truncated: false }),
    uploadFile: emptyRespApi.upload,
  });
  assert.equal(noNameRes.copied.length, 0, 'missing server name is never marked Copied');
  assert.equal(noNameRes.notCopied.length, 1);
});

// ── 4. Attacks 3, 4 & 10: Partial failure -> Done + Try again, pre-copy long warning + "(first part)" name, archived project, read-only storage ──

test('Item 7 (Attacks 3, 4 & 10): pre-copy long warning, "(first part)" filename, Done + Try again on partial failure, archived project, read-only storage', async () => {
  const serverState = {
    projectFolder: 'QA/Projects/p1',
    files: [{ name: 'QA/Projects/p1/Text/existing.md', source: 'QA/Projects/p1', attachment: { bytes: 10, group: 'Text', state: 'extracted' } }],
  };
  const uploadSrv = makeUploadServer(serverState);
  let brokenFixed = false;
  const tree = {
    '': [
      { name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' },
      { name: 'readme.md', path: 'readme.md', isDir: false, size: 120, ext: '.md' },
      { name: 'photo.png', path: 'photo.png', isDir: false, size: 5000, ext: '.png' },
    ],
    'Notes': [
      { name: 'big-log.txt', path: 'Notes/big-log.txt', isDir: false, size: 950000, ext: '.txt' },
      { name: 'broken.txt', path: 'Notes/broken.txt', isDir: false, size: 80, ext: '.txt' },
    ],
  };
  const project = () => ({ id: 'p1', name: 'Archived QA', archived: true, goal: '', instructions: '', memories: [], projectFolder: serverState.projectFolder, files: [...serverState.files], sourceFolders: [], routing: 'auto', chats: [] });

  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [project()], freeChats: [] };
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
    if (rel.startsWith('/api/integrations/storage/files')) {
      const sub = decodeURIComponent(rel.slice('/api/integrations/storage/files'.length)).replace(/^\/+/, '');
      return { entries: tree[sub] || [] };
    }
    if (rel === '/api/integrations/storage/file' && method === 'POST') {
      if (body.path === 'readme.md') return { name: 'readme.md', content: 'root readme', truncated: false };
      if (body.path === 'Notes/big-log.txt') return { name: 'big-log.txt', content: 'first part of log', truncated: true };
      if (body.path === 'Notes/broken.txt') {
        if (brokenFixed) return { name: 'broken.txt', content: 'now available', truncated: false };
        return json({ error: 'storage returned 404' }, 502);
      }
      return json({ error: 'storage returned 404' }, 502);
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: project(), api: uploadSrv })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));

    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="readme.md"]'));
    assert.equal(d.q('[data-storage-copy-file="photo.png"]').disabled, true);

    await d.click(d.q('[data-storage-copy-file="readme.md"]'));
    await d.click(d.q('[data-storage-copy-dir="Notes"]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="Notes/big-log.txt"]'));

    // Attack 4: pre-copy warning shown before copying big-log.txt
    assert.match(d.q('[data-storage-copy-file="Notes/big-log.txt"]').textContent, /Only the first part fits/);

    await d.click(d.q('[data-storage-copy-file="Notes/big-log.txt"]'));
    await d.click(d.q('[data-storage-copy-file="Notes/broken.txt"]'));
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-result]'));

    // Truncated file uploaded under "(first part)" name
    assert.match(d.q('[data-storage-copy-in]').textContent, /big-log \(first part\)\.txt/);
    assert.ok(serverState.files.some((f) => f.name.endsWith('/big-log (first part).txt')), 'project list permanently keeps (first part) name');
    assert.match(d.q('[data-storage-copy-failed]').textContent, /broken\.txt/);
    assert.ok(!d.q('[data-storage-copy-failed]').textContent.includes('storage returned 404'));

    // Attack 3: after partial copy, close button is "Done", failed file stays ticked, primary button is "Try again"
    assert.equal(d.q('[data-storage-copy-close]').textContent.trim(), 'Done');
    assert.equal(d.q('[data-storage-copy-submit]').textContent.trim(), 'Try again');
    assert.equal(d.q('[data-storage-copy-file="Notes/broken.txt"]').getAttribute('aria-checked'), 'true');

    // Clicking "Try again" retries only broken.txt
    brokenFixed = true;
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-in]') && d.q('[data-storage-copy-in]').textContent.includes('broken.txt'));
    assert.equal(d.q('[data-storage-copy-failed]'), null, 'failed list gone after retry succeeds');
    assert.equal(d.q('[data-storage-copy-close]').textContent.trim(), 'Done');

    // Read-only storage invariant
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/integrations/storage') && (r.method === 'DELETE' || r.method === 'PUT')).length, 0);
  });
});

// ── 5. Attack 6: Stop button AND unmount abort mid-copy ──────────────────────────────────────

test('Item 7 (Attack 6): pressing Stop ends copying after current file and tells what is in; unmounting stops remaining reads/uploads', async () => {
  const makeFixture = () => {
    const serverState = { projectFolder: 'QA/Projects/p1', files: [] };
    const uploadSrv = makeUploadServer(serverState);
    const readCalls = [];
    let releaseFirst = null;
    const tree = {
      '': [
        { name: 'one.txt', path: 'one.txt', isDir: false, size: 10, ext: '.txt' },
        { name: 'two.txt', path: 'two.txt', isDir: false, size: 10, ext: '.txt' },
        { name: 'three.txt', path: 'three.txt', isDir: false, size: 10, ext: '.txt' },
      ],
    };
    const project = { id: 'p1', name: 'Stop QA', goal: '', instructions: '', memories: [], projectFolder: 'QA/Projects/p1', files: [], sourceFolders: [], routing: 'auto', chats: [] };
    const handler = (rel, method, body) => {
      if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
      if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
      if (rel.startsWith('/api/integrations/storage/files')) return { entries: tree[''] };
      if (rel === '/api/integrations/storage/file' && method === 'POST') {
        readCalls.push(body.path);
        if (body.path === 'one.txt') {
          return new Promise((resolve) => { releaseFirst = () => resolve(json({ name: 'one.txt', content: 'first', truncated: false })); });
        }
        return { name: body.path, content: body.path, truncated: false };
      }
      return undefined;
    };
    return { serverState, uploadSrv, readCalls, getReleaseFirst: () => releaseFirst, project, handler };
  };

  // Part A: Pressing Stop during file 1 upload finishes file 1 and never reads file 2 or 3
  const f1 = makeFixture();
  let releaseUpload1 = null;
  const slowUpload = {
    plan: async () => { throw new Error('unused'); },
    upload: async (projectId, body) => {
      const res = await f1.uploadSrv.upload(projectId, body);
      if (body.name === 'one.txt') {
        await new Promise((resolve) => { releaseUpload1 = resolve; });
      }
      return res;
    },
  };
  await withDom(server, { handler: f1.handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: f1.project, api: slowUpload })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="one.txt"]'));
    await d.click(d.q('[data-storage-copy-file="one.txt"]'));
    await d.click(d.q('[data-storage-copy-file="two.txt"]'));
    await d.click(d.q('[data-storage-copy-file="three.txt"]'));

    await d.act(() => { d.q('[data-storage-copy-submit]').click(); });
    await d.waitFor(() => f1.getReleaseFirst() && d.q('[data-storage-copy-stop]'));
    f1.getReleaseFirst()();
    await d.waitFor(() => releaseUpload1);

    // Press Stop while one.txt is uploading -> one.txt finishes and is reported in Copied, two.txt & three.txt are never read
    await d.click(d.q('[data-storage-copy-stop]'));
    releaseUpload1();
    await d.waitFor(() => d.q('[data-storage-copy-stopped]'));

    assert.deepEqual(f1.readCalls, ['one.txt'], 'never reads two.txt or three.txt after Stop');
    assert.match(d.q('[data-storage-copy-in]').textContent, /one\.txt/);
    assert.equal(d.q('[data-storage-copy-close]').textContent.trim(), 'Done');
    assert.equal(d.q('[data-storage-copy-file="two.txt"]').getAttribute('aria-checked'), 'true', 'uncopied file stays ticked');
  });

  // Part B: Unmounting mid-copy aborts cleanly (never uploads file 1 if still reading, never reads file 2 or 3)
  const f2 = makeFixture();
  await withDom(server, { handler: f2.handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: f2.project, api: f2.uploadSrv })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="one.txt"]'));
    await d.click(d.q('[data-storage-copy-file="one.txt"]'));
    await d.click(d.q('[data-storage-copy-file="two.txt"]'));
    await d.act(() => { d.q('[data-storage-copy-submit]').click(); });
    await d.waitFor(() => f2.getReleaseFirst());

    // Navigate away / unmount before file 1 read completes
    await d.mount(E('div', null, 'left page'));
    f2.getReleaseFirst()();
    await d.settle();
    assert.deepEqual(f2.readCalls, ['one.txt'], 'unmount stops remaining storage reads');
    assert.equal(f2.uploadSrv.uploads.length, 0, 'unmount skips upload after read aborted');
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

// ── 6. Item 8: New folder (Attacks 7 & 8 included) ───────────────────────────────────────────

test('Item 8 (Attack 8): StorageFolder creates a folder, reloads from server, guards double-submit, validates slashes/bidi/500-char, and maps 403/503/offline', async () => {
  const tree = {
    '': [{ name: 'Noevia', path: 'Noevia', isDir: true, size: null, ext: '' }],
    'Noevia': [{ name: 'Diary', path: 'Noevia/Diary', isDir: true, size: null, ext: '' }],
  };
  let failFolder = null;
  let holdCreate = null;
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/integrations/storage/files') && method === 'GET') {
      const sub = decodeURIComponent(rel.slice('/api/integrations/storage/files'.length)).replace(/^\/+/, '');
      return { entries: tree[sub] || [] };
    }
    if (rel === '/api/integrations/storage/folder' && method === 'POST') {
      const finish = () => {
        if (failFolder) return json({ error: failFolder.error }, failFolder.status);
        const clean = body.path.replace(/^\/+|\/+$/g, '');
        const parts = clean.split('/');
        const name = parts[parts.length - 1];
        const parent = parts.slice(0, -1).join('/');
        const list = tree[parent] || (tree[parent] = []);
        const existed = list.some((e) => e.name === name);
        if (!existed) list.push({ name, path: clean, isDir: true, size: null, ext: '' });
        return json({ path: clean, existed });
      };
      if (holdCreate) return new Promise((resolve) => { holdCreate.push(() => resolve(finish())); });
      return finish();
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

    // Double-submit guard while creating RTL + odd chars folder
    holdCreate = [];
    await d.setValue(d.q('[data-new-folder-input]'), 'תיקייה <2027>');
    const submitBtn = d.q('[data-new-folder-submit]');
    await d.act(() => { submitBtn.click(); submitBtn.click(); });
    assert.equal(holdCreate.length, 1, 'double-click only sends one MKCOL request');
    holdCreate.shift()();
    holdCreate = null;
    await d.waitFor(() => d.q('[data-new-folder-status]') && d.text().includes('תיקייה <2027>'));
    assert.match(d.q('[data-new-folder-status]').textContent, /Created “תיקייה <2027>”/);
    const createdReq = d.requests.find((r) => r.url === '/api/integrations/storage/folder');
    assert.deepEqual(createdReq.body, { path: 'Noevia/תיקייה <2027>' });

    // Existing folder reports existed cleanly and overwrites nothing
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Diary');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => /already exists here/.test(d.q('[data-new-folder-status]')?.textContent || ''));
    assert.equal(tree.Noevia.filter((e) => e.name === 'Diary').length, 1, 'existing folder untouched');

    // Remote 403 wrapped in 502 (matching Rust) shows create-permission wording
    failFolder = { status: 502, error: 'could not create "Noevia/Denied" (403)' };
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Denied');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => d.q('[data-new-folder-error]'));
    assert.match(d.q('[data-new-folder-error]').textContent, /permission to create a folder here/i);

    // Server busy 503 shows plain sentence without raw text
    failFolder = { status: 503, error: 'RAW_503_MSG' };
    await d.setValue(d.q('[data-new-folder-input]'), 'Another');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => /busy right now/.test(d.q('[data-new-folder-error]')?.textContent || ''));
    assert.ok(!d.q('[data-new-folder-error]').textContent.includes('RAW_503_MSG'));
  });
});

test('Item 8 (Attack 7): New folder is shown ONLY for webdav and nextcloud (never while kind is unknown, S3, or local), and Escape closes only the input', async () => {
  const tree = { '': [{ name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' }] };
  const project = { id: 'p1', name: 'Test', goal: '', instructions: '', memories: [], files: [], sourceFolders: [], routing: 'auto', chats: [] };

  // Part A: While fetchStorage is pending (kind unknown) or resolves to s3/local or fails -> NO New folder button
  for (const mode of ['pending', 's3', 'local', 'error']) {
    let releaseStorage = null;
    const handler = (rel) => {
      if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
      if (rel === '/api/integrations/storage') {
        if (mode === 'pending') return new Promise((resolve) => { releaseStorage = () => resolve(json({ kind: 's3', baseUrl: 'https://s3.invalid', username: 'k', corpusRoot: '' })); });
        if (mode === 'error') return json({ error: 'boom' }, 500);
        return { kind: mode, baseUrl: 'https://s.invalid', username: 'qa', corpusRoot: '' };
      }
      if (rel.startsWith('/api/integrations/storage/files')) return { entries: tree[''] };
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
      await d.waitFor(() => d.q('[data-browse-link="Notes"]'));
      assert.equal(d.q('[data-new-folder-open]'), null, `New folder hidden when storageKind is ${mode}`);
      if (releaseStorage) { releaseStorage(); await d.settle(); assert.equal(d.q('[data-new-folder-open]'), null); }
    });
  }

  // Part B: On nextcloud/webdav, New folder appears, Escape closes only the inline form, and created folder appears ready to link
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
    if (rel === '/api/integrations/storage') return { kind: 'webdav', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true };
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

    // Escape closes only the inline form, dialog stays open
    await d.click(d.q('[data-new-folder-open]'));
    const input = d.q('[data-new-folder-input]');
    assert.ok(input);
    await d.act(() => {
      input.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    await d.settle();
    assert.equal(d.q('[data-new-folder-form]'), null, 'Escape closes inline form');
    assert.ok(d.q('[data-new-folder-open]'), 'dialog stays open');

    // Create folder and see it ready to link
    await d.click(d.q('[data-new-folder-open]'));
    await d.setValue(d.q('[data-new-folder-input]'), 'Research 2027');
    await d.click(d.q('[data-new-folder-submit]'));
    await d.waitFor(() => d.q('[data-browse-link="Research 2027"]'));
    assert.match(d.q('[data-new-folder-status]').textContent, /Created “Research 2027”/);
  });
});

// ── 7. Round 2 Review Attacks (Attacks 11–17) ───────────────────────────────────────────────

test('Item 7 (Attack 11 / R2-B1): ambiguous upload is "unknown" (blaming project, not storage), reloads to check name+size, and "Try again" checks first so nothing lands twice', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // Case A: upload saves file on server, poll drops with network error, immediate loadProject succeeds -> counts as copied immediately!
  const srvFilesA = [];
  let uploadCallsA = 0;
  const resA = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'report.md', name: 'report.md' }],
    readFile: async () => ({ name: 'report.md', content: 'hello world', truncated: false }),
    uploadFile: async (_id, body) => {
      uploadCallsA++;
      const rawBuf = Buffer.from(body.dataBase64, 'base64');
      srvFilesA.push({ name: `QA/Projects/p1/Text/${body.name}`, source: 'QA/Projects/p1', attachment: { id: sha256Buf(rawBuf), bytes: rawBuf.length, group: 'Text', state: 'extracted' } });
      throw new TypeError('Failed to fetch');
    },
    loadProject: async () => ({ id: 'p1', projectFolder: 'QA/Projects/p1', files: [...srvFilesA] }),
  });
  assert.equal(uploadCallsA, 1);
  assert.equal(resA.copied.length, 1, 'confirmed via fresh project load as copied');
  assert.equal(resA.copied[0].savedName, 'report.md');
  assert.equal(resA.unknown.length, 0);
  assert.equal(resA.notCopied.length, 0);

  // Case B: upload saves file on server, BOTH poll AND immediate loadProject drop -> "unknown" (blaming project, not storage),
  // stays ticked with "Try again"; when user clicks "Try again", loadProject checks first, sees report.md (same name + bytes),
  // and marks it copied with ZERO second upload (no report (2).md duplicate!).
  const serverState = { projectFolder: 'QA/Projects/p1', files: [] };
  let dropPhase = true;
  let uploadCallsB = 0;
  const uploadSrvB = {
    plan: async () => { throw new Error('unused'); },
    upload: async (_id, body) => {
      uploadCallsB++;
      const rawBuf = Buffer.from(body.dataBase64, 'base64');
      if (dropPhase) {
        serverState.files.push({ name: `QA/Projects/p1/Text/${body.name}`, source: 'QA/Projects/p1', attachment: { id: sha256Buf(rawBuf), bytes: rawBuf.length, group: 'Text', state: 'extracted' } });
        throw new Error('Upload timed out; retry.');
      }
      throw new Error('SHOULD NOT UPLOAD A SECOND TIME');
    },
  };
  let workspaceCalls = 0;
  const projectSnap = () => ({ id: 'p1', name: 'QA', goal: '', instructions: '', memories: [], projectFolder: serverState.projectFolder, files: [...serverState.files], sourceFolders: [], routing: 'auto', chats: [] });
  const handler = (rel, method) => {
    if (rel === '/api/workspace') {
      workspaceCalls++;
      // Fail the immediate reload during dropPhase (after initial mount's load)
      if (dropPhase && workspaceCalls > 1) return Promise.reject(new TypeError('Failed to fetch'));
      return { projects: [projectSnap()], freeChats: [] };
    }
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
    if (rel.startsWith('/api/integrations/storage/files')) return { entries: [{ name: 'report.md', path: 'report.md', isDir: false, size: 11, ext: '.md' }] };
    if (rel === '/api/integrations/storage/file' && method === 'POST') return { name: 'report.md', content: 'hello world', truncated: false };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project: projectSnap(), api: uploadSrvB })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="report.md"]'));
    await d.click(d.q('[data-storage-copy-file="report.md"]'));
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-unknown]'));

    const unk = d.q('[data-storage-copy-unknown]');
    assert.match(unk.textContent, /Status unclear \(1\)/);
    assert.match(unk.textContent, /project/i, 'blames the project, not storage');
    assert.ok(!/\bstorage\b/i.test(unk.textContent), 'never blames storage for a project upload timeout');
    assert.equal(d.q('[data-storage-copy-failed]'), null, 'unknown is separate from failed');
    assert.equal(d.q('[data-storage-copy-close]').textContent.trim(), 'Done');
    assert.equal(d.q('[data-storage-copy-submit]').textContent.trim(), 'Try again');

    // Network recovers -> press Try again -> checks project first, recognizes report.md, ZERO second upload!
    dropPhase = false;
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-in]'));
    assert.equal(uploadCallsB, 1, 'Try again never uploaded a second copy');
    assert.equal(serverState.files.length, 1, 'no report (2).md duplicate landed');
    assert.match(d.q('[data-storage-copy-in]').textContent, /report\.md/);
    assert.equal(d.q('[data-storage-copy-unknown]'), null);
  });
});

test('Item 7 (Attack 12 / R2-B2): Stop aborts between uploadUnderFreeName 409 attempts and Stop during the last file counts as stopped', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // Part A: Stop pressed while attempt 1 is in flight and attempt 1 returns 409 sourceExists -> ZERO attempt 2!
  const ctrl1 = new AbortController();
  let attempts1 = 0;
  const r1 = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'clash.md', name: 'clash.md' }],
    readFile: async () => ({ name: 'clash.md', content: 'data', truncated: false }),
    uploadFile: async () => {
      attempts1++;
      ctrl1.abort(); // user pressed Stop while attempt 1 was in flight
      throw Object.assign(new Error('A source with that name already exists.'), { status: 409, code: 'sourceExists' });
    },
    signal: ctrl1.signal,
  });
  assert.equal(attempts1, 1, 'never fires attempt 2..10 after Stop');
  assert.equal(r1.stopped, true, 'stopped is true');
  assert.equal(r1.notCopied.length, 0, 'no spurious notCopied error after Stop');

  // Part B: Stop pressed while the ONLY / LAST file's upload succeeds -> file counts as copied AND stopped is true!
  const ctrl2 = new AbortController();
  const r2 = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'last.md', name: 'last.md' }],
    readFile: async () => ({ name: 'last.md', content: 'data', truncated: false }),
    uploadFile: async (_id, body) => {
      ctrl2.abort();
      return { name: body.name, path: `QA/Projects/p1/Text/${body.name}`, bytes: 4 };
    },
    signal: ctrl2.signal,
  });
  assert.equal(r2.copied.length, 1);
  assert.equal(r2.stopped, true, 'Stop pressed during the last file still reports stopped: true');
});

test('Item 7 (Attacks 13 & 14 / R2-B3): projectLimit / 404 / 403 end batch immediately with one translated sentence; job.status preserved in api.ts; non-English locales leak zero English', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // Fatal project errors: projectLimit (exact Rust code+message), 404 (project gone), 403 (not allowed)
  for (const [label, errObj, expectRe] of [
    ['projectLimit', Object.assign(new Error('A project holds at most 1000 sources.'), { status: 400, code: 'projectLimit' }), /file limit/i],
    ['404 gone', Object.assign(new Error('no such project'), { status: 404 }), /no longer available/i],
    ['403 forbidden', Object.assign(new Error('Forbidden'), { status: 403 }), /permission to add files to this project/i],
  ]) {
    const reads = [];
    const uploads = [];
    const res = await m.copyStorageFilesToProject({
      project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
      selected: [
        { path: 'a.txt', name: 'a.txt' },
        { path: 'b.txt', name: 'b.txt' },
        { path: 'c.txt', name: 'c.txt' },
      ],
      readFile: async (p) => { reads.push(p); return { name: p, content: 'x', truncated: false }; },
      uploadFile: async (_id, body) => { uploads.push(body.name); throw errObj; },
    });
    assert.deepEqual(reads, ['a.txt'], `${label}: stops immediately without reading b.txt or c.txt`);
    assert.deepEqual(uploads, ['a.txt'], `${label}: stops immediately without uploading b.txt or c.txt`);
    assert.equal(res.notCopied.length, 3, `${label}: all 3 files listed as not copied`);
    assert.match(res.batchError || '', expectRe, `${label}: single batch sentence matches`);
  }

  // Verify api.ts uploadProjectFile preserves job.status (404 & 413) on background job failures
  const fs = require('node:fs');
  const apiSrc = fs.readFileSync(require('node:path').join(__dirname, '..', '..', 'src', 'shared', 'api.ts'), 'utf8');
  assert.match(apiSrc, /throw failureWithCode\(job\.body\?\.error \|\| 'Source processing failed', job\.body\?\.code, job\.status \|\| 500\)/, 'api.ts preserves job.status');
  assert.match(m.projectSaveProblem(Object.assign(new Error('That file is larger than the 25 MB limit.'), { status: 413 })), /too large/i);

  // Non-English locale (de-DE): EVERY code translates via v2 i18n (zero hardcoded English from storageCodeText!)
  await withDom(server, { language: 'de-DE' }, async (d) => {
    const { wantLocale, isReady } = await d.ssr('/src/v2/i18n/registry.ts');
    const mod = await d.ssr('/src/v2/lib/storage-picker-model.ts');
    wantLocale('de-DE');
    await d.waitFor(() => isReady('de-DE'));
    const timeoutDe = mod.projectSaveProblem({ code: 'storageTimeout' });
    const limitDe = mod.projectSaveProblem({ status: 400, code: 'projectLimit', message: 'A project holds at most 1000 sources.' });
    const goneDe = mod.projectSaveProblem({ status: 404, message: 'no such project' });
    const unreachDe = mod.projectSaveProblem(new TypeError('Failed to fetch'));
    assert.match(timeoutDe, /zu lange/i, `de-DE storageTimeout translated (${timeoutDe})`);
    assert.match(limitDe, /Dateilimit/i, `de-DE projectLimit translated (${limitDe})`);
    assert.match(goneDe, /nicht mehr verfügbar/i, `de-DE 404 translated (${goneDe})`);
    assert.match(unreachDe, /Projekt/i, `de-DE unreachable blames project in German (${unreachDe})`);
    assert.ok(!/Storage did not answer/i.test(timeoutDe), 'no hardcoded English from storageCodeText');
  });
});

test('Item 7 (Attack 15 / R2-B4): single formatProjectFileName keeps extension, "(first part)", and " (2)" intact around 200 UTF-16 units', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // 1. Already-tagged >200-unit name keeps BOTH "(first part)" AND ".md"
  const alreadyTaggedLong = `${'a'.repeat(200)} (first part).md`;
  const f1 = m.formatProjectFileName(alreadyTaggedLong, { truncated: true, firstPartTag: 'first part' });
  assert.ok(f1.length <= 200, `already-tagged <= 200 (${f1.length})`);
  assert.ok(f1.endsWith(' (first part).md'), `keeps tag and ext: ${f1.slice(-24)}`);

  // 2. 200-unit truncated name with copyNumber 2 keeps "(first part)", " (2)", AND ".md" (never shredded!)
  const f2 = m.formatProjectFileName(alreadyTaggedLong, { truncated: true, copyNumber: 2, firstPartTag: 'first part' });
  assert.ok(f2.length <= 200, `collision <= 200 (${f2.length})`);
  assert.ok(f2.endsWith(' (first part) (2).md'), `keeps tag, (2), and ext: ${f2.slice(-28)}`);

  // 3. Exact boundary sweep from 175..205 with emoji right at cut point: zero lone surrogates, always <=200, always ends with tag + (2) + .txt
  for (let len = 175; len <= 205; len++) {
    const withEmoji = `${'b'.repeat(len)}😀tail.txt`;
    const out = m.formatProjectFileName(withEmoji, { truncated: true, copyNumber: 2, firstPartTag: 'first part' });
    assert.ok(out.length <= 200, `len=${len} -> ${out.length} <= 200`);
    assert.ok(out.endsWith(' (first part) (2).txt'), `len=${len} keeps suffix (${out.slice(-25)})`);
    for (let i = 0; i < out.length; i++) {
      const c = out.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff) {
        const next = out.charCodeAt(i + 1);
        assert.ok(next >= 0xdc00 && next <= 0xdfff, `len=${len} no lone high surrogate at ${i}`);
        i += 1;
      } else {
        assert.ok(!(c >= 0xdc00 && c <= 0xdfff), `len=${len} no lone low surrogate at ${i}`);
      }
    }
  }

  // 4. Live 409 sourceExists retry on a 200-unit truncated file through copyStorageFilesToProject preserves "(first part) (2).md"
  const hugeName = `${'x'.repeat(210)}.md`;
  const existing200 = m.formatProjectFileName(hugeName, { truncated: true, firstPartTag: 'first part' });
  const srvState = { projectFolder: 'QA/Projects/p1', files: [{ name: `QA/Projects/p1/Text/${existing200}`, source: 'QA/Projects/p1', attachment: { bytes: 5 } }] };
  const upSrv = makeUploadServer(srvState);
  const res = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] }, // stale Tab A does not know existing200 exists!
    selected: [{ path: hugeName, name: hugeName }],
    readFile: async () => ({ name: hugeName, content: 'cut', truncated: true }),
    uploadFile: upSrv.upload,
  });
  assert.equal(res.copied.length, 1);
  assert.ok(res.copied[0].savedName.length <= 200, `savedName <= 200 (${res.copied[0].savedName.length})`);
  assert.ok(res.copied[0].savedName.endsWith(' (first part) (2).md'), `409 retry keeps intact tag + (2) + .md: ${res.copied[0].savedName.slice(-30)}`);
});

test('Item 7 (Attacks 16 & 17 / R2-B5): two-tier pre-copy length hint (>800k vs 200k..800k vs <200k), and server truncated flag decides on copy', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 199_999 }), 'none');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 200_000 }), 'maybe');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 350_000 }), 'maybe');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 800_000 }), 'maybe');
  assert.equal(m.storageFileLengthHint({ isDir: false, size: 800_001 }), 'truncated');
  assert.equal(m.storageFileLengthHint({ isDir: true, size: 999_999 }), 'none');

  // 350 kB multi-byte UTF-8 file shows "May be too long to fit whole." before copy,
  // and if server says truncated: false, lands WITHOUT "(first part)"!
  // Meanwhile a 50 kB file that grew before copy and returns truncated: true DOES get "(first part)"!
  const srvState = { projectFolder: 'QA/Projects/p1', files: [] };
  const upSrv = makeUploadServer(srvState);
  const project = { id: 'p1', name: 'QA', goal: '', instructions: '', memories: [], projectFolder: 'QA/Projects/p1', files: [], sourceFolders: [], routing: 'auto', chats: [] };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [{ ...project, files: [...srvState.files] }], freeChats: [] };
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: false };
    if (rel.startsWith('/api/integrations/storage/files')) {
      return {
        entries: [
          { name: 'small.txt', path: 'small.txt', isDir: false, size: 50_000, ext: '.txt' },
          { name: 'hebrew-350k.txt', path: 'hebrew-350k.txt', isDir: false, size: 350_000, ext: '.txt' },
          { name: 'huge-900k.txt', path: 'huge-900k.txt', isDir: false, size: 900_000, ext: '.txt' },
        ],
      };
    }
    if (rel === '/api/integrations/storage/file' && method === 'POST') {
      if (body.path === 'small.txt') return { name: 'small.txt', content: 'grew after listing', truncated: true };
      if (body.path === 'hebrew-350k.txt') return { name: 'hebrew-350k.txt', content: 'fits whole', truncated: false };
      return { name: 'huge-900k.txt', content: 'cut off', truncated: true };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { FilesCard } = await d.ssr('/src/v2/surfaces/ProjectFiles.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(FilesCard, { project, api: upSrv })));
    await d.waitFor(() => d.q('[data-storage-file-pick]'));
    await d.click(d.q('[data-storage-file-pick]'));
    await d.waitFor(() => d.q('[data-storage-copy-file="small.txt"]'));

    assert.equal(d.q('[data-storage-copy-file="small.txt"] [data-storage-copy-long]'), null, '<200k shows no warning');
    assert.match(d.q('[data-storage-copy-file="hebrew-350k.txt"] [data-storage-copy-long="maybe"]').textContent, /May be too long to fit whole/);
    assert.match(d.q('[data-storage-copy-file="huge-900k.txt"] [data-storage-copy-long="truncated"]').textContent, /Only the first part fits/);

    await d.click(d.q('[data-storage-copy-file="small.txt"]'));
    await d.click(d.q('[data-storage-copy-file="hebrew-350k.txt"]'));
    await d.click(d.q('[data-storage-copy-submit]'));
    await d.waitFor(() => d.q('[data-storage-copy-in]'));

    const saved = srvState.files.map((f) => f.name.split('/').pop());
    assert.ok(saved.includes('small (first part).txt'), 'server truncated:true adds (first part) even if listed <200k');
    assert.ok(saved.includes('hebrew-350k.txt'), 'server truncated:false keeps plain name even if listed 350k');
  });
});

// ── 8. Round 3 Review Attacks (R3-B1 & R3-B2) ───────────────────────────────────────────────

test('Item 7 (R3-B1): "Already there" requires matching 64-hex SHA-256 attachment.id; different content, non-64-hex id, or missing crypto.subtle stay Status unclear', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // 1. Same name + exact same byte length (10 bytes), DIFFERENT content from Tab B -> NOT matched as Copied; stays Status unclear!
  const tabBBytes = Buffer.from('Tab B text', 'utf8');
  const tabBState = {
    projectFolder: 'QA/Projects/p1',
    files: [{ name: 'QA/Projects/p1/Text/notes.md', source: 'QA/Projects/p1', attachment: { id: sha256Buf(tabBBytes), bytes: tabBBytes.length, group: 'Text', state: 'extracted' } }],
  };
  const rDiff = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'notes.md', name: 'notes.md' }],
    readFile: async () => ({ name: 'notes.md', content: 'Tab A text', truncated: false }),
    uploadFile: async () => { throw new TypeError('Failed to fetch'); },
    loadProject: async () => ({ id: 'p1', projectFolder: tabBState.projectFolder, files: [...tabBState.files] }),
  });
  assert.equal(rDiff.copied.length, 0, 'different SHA-256 never falsely marked Copied');
  assert.equal(rDiff.unknown.length, 1, 'stays Status unclear');

  // On Try again: because both hashes are 64-hex and DIFFER, Tab A knows notes.md is Tab B's file and uploads Tab A's as notes (2).md!
  const upSrv = makeUploadServer(tabBState);
  const pendingDiff = new Map([[rDiff.unknown[0].path, rDiff.unknown[0].pending]]);
  const rRetryDiff = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'notes.md', name: 'notes.md' }],
    readFile: async () => ({ name: 'notes.md', content: 'Tab A text', truncated: false }),
    uploadFile: upSrv.upload,
    loadProject: async () => ({ id: 'p1', projectFolder: tabBState.projectFolder, files: [...tabBState.files] }),
    pendingChecks: pendingDiff,
  });
  assert.equal(rRetryDiff.copied.length, 1, 'Tab A uploads its own file on Try again without losing it');
  assert.equal(rRetryDiff.copied[0].savedName, 'notes (2).md', 'Tab B file preserved; Tab A gets notes (2).md');

  // 2. Non-64-hex attachment.id -> stays Status unclear, NEVER Copied (both initially and on Try again)
  const nonHexProject = {
    id: 'p1',
    projectFolder: 'QA/Projects/p1',
    files: [{ name: 'QA/Projects/p1/Text/notes.md', source: 'QA/Projects/p1', attachment: { id: 'att-not-64-hex', bytes: 10, group: 'Text', state: 'extracted' } }],
  };
  const rNonHex = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'notes.md', name: 'notes.md' }],
    readFile: async () => ({ name: 'notes.md', content: 'Tab A text', truncated: false }),
    uploadFile: async () => { throw new Error('Upload timed out; retry.'); },
    loadProject: async () => nonHexProject,
  });
  assert.equal(rNonHex.copied.length, 0, 'non-64-hex attachment.id never counts as Copied');
  assert.equal(rNonHex.unknown.length, 1, 'stays Status unclear');
  let retryUploadCalls = 0;
  const rNonHexRetry = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [{ path: 'notes.md', name: 'notes.md' }],
    readFile: async () => ({ name: 'notes.md', content: 'Tab A text', truncated: false }),
    uploadFile: async () => { retryUploadCalls++; throw new Error('should not upload'); },
    loadProject: async () => nonHexProject,
    pendingChecks: new Map([[rNonHex.unknown[0].path, rNonHex.unknown[0].pending]]),
  });
  assert.equal(rNonHexRetry.copied.length, 0, 'Try again still never falsely marks Copied');
  assert.equal(rNonHexRetry.unknown.length, 1, 'Try again keeps Status unclear');
  assert.equal(retryUploadCalls, 0, 'Try again does not silently duplicate when id is unverifiable');

  // 3. Browser without crypto.subtle (plain http) -> stays Status unclear, NEVER Copied
  const origCryptoDesc = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
  Object.defineProperty(globalThis, 'crypto', { value: {}, configurable: true, writable: true });
  try {
    const tabABytes = Buffer.from('Tab A text', 'utf8');
    const sameProject = {
      id: 'p1',
      projectFolder: 'QA/Projects/p1',
      files: [{ name: 'QA/Projects/p1/Text/notes.md', source: 'QA/Projects/p1', attachment: { id: sha256Buf(tabABytes), bytes: tabABytes.length, group: 'Text', state: 'extracted' } }],
    };
    const rNoSubtle = await m.copyStorageFilesToProject({
      project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
      selected: [{ path: 'notes.md', name: 'notes.md' }],
      readFile: async () => ({ name: 'notes.md', content: 'Tab A text', truncated: false }),
      uploadFile: async () => { throw new Error('Upload timed out; retry.'); },
      loadProject: async () => sameProject,
    });
    assert.equal(rNoSubtle.copied.length, 0, 'without crypto.subtle, never counts as Copied');
    assert.equal(rNoSubtle.unknown.length, 1, 'without crypto.subtle, stays Status unclear');
    assert.equal(rNoSubtle.unknown[0].pending.expectedSha256, '');
  } finally {
    if (origCryptoDesc) Object.defineProperty(globalThis, 'crypto', origCryptoDesc);
  }
});

test('Item 7 (R3-B2): names ending in "(2026)" or "(2)" arrive unchanged into an empty project, and get " (2)" only on real collision', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/storage-picker-model.ts');

  // 1. Empty project: "budget (2026).csv" and "notes (2).md" arrive UNCHANGED, renamed: false
  const emptyState = { projectFolder: 'QA/Projects/p1', files: [] };
  const upEmpty = makeUploadServer(emptyState);
  const resEmpty = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [
      { path: 'budget (2026).csv', name: 'budget (2026).csv' },
      { path: 'notes (2).md', name: 'notes (2).md' },
    ],
    readFile: async (p) => ({ name: p, content: `data:${p}`, truncated: false }),
    uploadFile: upEmpty.upload,
  });
  assert.equal(resEmpty.copied.length, 2);
  assert.equal(resEmpty.copied[0].savedName, 'budget (2026).csv', 'budget (2026).csv unchanged in empty project');
  assert.equal(resEmpty.copied[0].renamed, false, 'budget (2026).csv not reported as renamed');
  assert.equal(resEmpty.copied[1].savedName, 'notes (2).md', 'notes (2).md unchanged in empty project');
  assert.equal(resEmpty.copied[1].renamed, false, 'notes (2).md not reported as renamed');

  // 2. Project that ALREADY has them (known locally): gets " (2)" cleanly
  const resTaken = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: emptyState.projectFolder, files: [...emptyState.files] },
    selected: [
      { path: 'budget (2026).csv', name: 'budget (2026).csv' },
      { path: 'notes (2).md', name: 'notes (2).md' },
    ],
    readFile: async (p) => ({ name: p, content: `data2:${p}`, truncated: false }),
    uploadFile: upEmpty.upload,
  });
  assert.equal(resTaken.copied.length, 2);
  assert.equal(resTaken.copied[0].savedName, 'budget (2026) (2).csv', 'collision gets (2)');
  assert.equal(resTaken.copied[0].renamed, true);
  assert.equal(resTaken.copied[1].savedName, 'notes (2) (2).md', 'collision gets (2)');
  assert.equal(resTaken.copied[1].renamed, true);

  // 3. Stale Tab A hitting live server 409 sourceExists on "budget (2026).csv" and "notes (2).md": gets " (3)" cleanly
  const resStale = await m.copyStorageFilesToProject({
    project: { id: 'p1', projectFolder: 'QA/Projects/p1', files: [] },
    selected: [
      { path: 'budget (2026).csv', name: 'budget (2026).csv' },
      { path: 'notes (2).md', name: 'notes (2).md' },
    ],
    readFile: async (p) => ({ name: p, content: `data3:${p}`, truncated: false }),
    uploadFile: upEmpty.upload,
  });
  assert.equal(resStale.copied.length, 2);
  assert.equal(resStale.copied[0].savedName, 'budget (2026) (3).csv', 'live 409 retry increments cleanly');
  assert.equal(resStale.copied[1].savedName, 'notes (2) (3).md', 'live 409 retry increments cleanly');
});
