'use strict';
// G5 Your data: export, import, how long chats are kept, archived chats; for every member. jsdom through Vite SSR
// with a fetch stub (not a real browser: no real file picker, no real download, no layout or focus handling).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const CHATS = () => [
  { id: 'c1', title: 'Weekend plans', preview: '', updatedAt: now - 1000 },
  { id: 'c2', title: 'Recipe ideas', preview: '', updatedAt: now - 5 * 86400000, archived: true },
  { id: 'c3', title: 'Trip plan', preview: '', updatedAt: now - 9 * 86400000, archived: true, pinned: false },
];

function world(over = {}) {
  const st = {
    chats: CHATS(), days: 0, preview: { 30: 2, 90: 1, 365: 0 }, previewNext: null, failRetention: false, failRetentionPut: false, failWorkspace: false,
    failExport: false, importsThatWork: Infinity, importReply: { imported: 2, skipped: [{ reason: 'already in this account' }], projectsCreated: 1 }, importFail: false, failRestore: false, ...over,
  };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return st.failWorkspace ? json({}, 500) : { projects: [], freeChats: st.chats };
    if (rel === '/api/freechats' && method === 'POST') { if (st.failRestore) return json({ error: 'POST /api/freechats failed: 500' }, 500); st.chats = mergeSaved(st.chats, body.chats); return { ok: true }; }
    if (rel === '/api/account/retention') {
      if (method === 'GET') {
        if (st.failRetention) return json({ error: 'GET /api/account/retention failed: 500' }, 500);
        const preview = st.previewNext ? { ...st.preview, ...st.previewNext } : st.preview;
        st.previewNext = null;
        return { days: st.days, periods: [30, 90, 365], preview };
      }
      if (st.failRetentionPut) return json({ error: 'HTTP 500 /api/account/retention' }, 500);
      st.days = body.days; return { days: body.days, deleted: body.days ? st.preview[String(body.days)] || 0 : 0 };
    }
    if (rel === '/api/export/conversations') {
      if (st.failExport) return json({ error: 'GET /api/export/conversations failed: 500' }, 500);
      return new Response('PK-zip-bytes', { status: 200, headers: { 'content-type': 'application/zip', 'content-disposition': 'attachment; filename="noevia-conversations-test.zip"' } });
    }
    if (rel === '/api/import/conversations') return st.importFail || --st.importsThatWork < 0 ? json({ error: 'POST /api/import/conversations failed: 500' }, 500) : st.importReply;
    return undefined;
  };
  return { st, handler };
}

const puts = (requests) => requests.filter((r) => r.method === 'PUT');
const posts = (requests, url) => requests.filter((r) => r.method === 'POST' && r.url === url);
const buttonIn = (d, root, label) => d.qa(`${root} button`).find((b) => b.textContent.trim().startsWith(label));
const GROUP = 'Delete chats I have not touched for';
const period = (d, name) => d.qa(`[role="radiogroup"][aria-label="${GROUP}"] [role="radio"]`).find((b) => b.textContent.trim() === name);

async function mountPane(d) {
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { DataPane } = await d.ssr('/src/v2/shell/DataPane.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(DataPane)));
  await d.settle();
}
/** Hands the page a file the way the browser does: the input's files list, then a change event. */
async function choose(d, name, content) {
  const input = d.q('input[type="file"]');
  const bytes = Buffer.from(content);
  const file = { name, arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) };
  Object.defineProperty(input, 'files', { value: [file], configurable: true });
  await d.act(async () => { input.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
  await d.settle();
}

test('a member sees all four parts, and no administrator request is sent', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /Export my chats/); assert.match(t, /Import chats/); assert.match(t, /Delete old chats automatically/); assert.match(t, /Archived chats/);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
    assert.deepEqual(puts(d.requests), []);
    assert.equal(period(d, 'Never').getAttribute('aria-checked'), 'true', 'off by default');
  });
});

test('Export downloads the ZIP and says which file', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    const downloads = [];
    d.w.HTMLAnchorElement.prototype.click = function click() { downloads.push(this.download); };
    await mountPane(d);
    await d.click(d.byText('button', 'Export'));
    await d.settle();
    assert.deepEqual(downloads, ['noevia-conversations-test.zip']);
    assert.match(d.text(), /Downloaded noevia-conversations-test\.zip/);
    assert.ok(d.requests.some((r) => r.url === '/api/export/conversations'));
  });
});

test('a failed export says so plainly, with no route or status text', async () => {
  const { handler } = world({ failExport: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.byText('button', 'Export'));
    await d.settle();
    const t = d.text();
    assert.match(t, /The export did not work\. Nothing was changed/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.equal(d.byText('button', 'Export').disabled, false, 'can try again');
  });
});

test('Import sends the chosen file and shows how many chats came in, how many were skipped and the projects created', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const before = d.requests.filter((r) => r.url === '/api/workspace').length;
    await choose(d, 'conversations.json', JSON.stringify({ conversations: [{ id: 'x1' }, { id: 'x2' }, { id: 'c1' }] }));
    const sent = posts(d.requests, '/api/import/conversations');
    assert.equal(sent.length, 1);
    assert.deepEqual(sent[0].body, { conversations: [{ id: 'x1' }, { id: 'x2' }, { id: 'c1' }] });
    assert.match(d.text(), /Imported 2 chats\. 1 was already here\. Created 1 project\./);
    assert.ok(d.requests.filter((r) => r.url === '/api/workspace').length > before, 'the chat list is read again so the new chats show');
  });
});

test('Import says "1 chat" for one, and explains each kind of skipped chat', async () => {
  const { handler } = world({ importReply: { imported: 1, skipped: [{ reason: 'already in this account; the copy in the file differs' }, { reason: 'repeated in this file' }, { reason: 'repeated in this file' }, { reason: 'something else' }], projectsCreated: 0 } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await choose(d, 'conversations.json', '[]');
    const t = d.text();
    assert.match(t, /Imported 1 chat\./);
    assert.match(t, /1 was not imported: the copy in the file differs from the one already here\./);
    assert.match(t, /2 were repeated in the file\./);
    assert.match(t, /1 was skipped\./);
    assert.doesNotMatch(t, /Created/);
  });
});

test('a file that is not an export is refused in plain words and nothing is sent', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await choose(d, 'notes.txt', 'this is not json');
    assert.match(d.text(), /That file is not a Noevia conversations export/);
    assert.deepEqual(posts(d.requests, '/api/import/conversations'), []);
  });
});

test('a failed import says nothing was added, with no route or status text', async () => {
  const { handler } = world({ importFail: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await choose(d, 'conversations.json', '[]');
    const t = d.text();
    assert.match(t, /The import did not work\. Nothing was added/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
  });
});

/** A ZIP of stored files, with what the page's reader needs of its headers. */
function zipOf(files) {
  const local = [], central = [];
  let at = 0;
  for (const [name, text] of Object.entries(files)) {
    const called = Buffer.from(name), data = Buffer.from(text);
    const head = Buffer.alloc(30), entry = Buffer.alloc(46);
    head.writeUInt32LE(0x04034b50, 0); head.writeUInt16LE(called.length, 26);
    entry.writeUInt32LE(0x02014b50, 0); entry.writeUInt32LE(data.length, 20); entry.writeUInt16LE(called.length, 28); entry.writeUInt32LE(at, 42);
    local.push(head, called, data); central.push(entry, called);
    at += head.length + called.length + data.length;
  }
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(Object.keys(files).length, 10); end.writeUInt32LE(at, 16);
  return Buffer.concat([...local, ...central, end]);
}
const PARTS = { 'chats/a.md': '# A', 'README.md': 'conversations-9.json', 'conversations.json': '{"chats":[1]}', 'conversations-2.json': '{"chats":[2]}', 'conversations-3.json': '{"chats":[3]}' };

test('every conversations file of an export in parts is imported, and the counts are of all of them', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await choose(d, 'export.zip', zipOf(PARTS));
    assert.deepEqual(posts(d.requests, '/api/import/conversations').map((r) => r.body), [{ chats: [1] }, { chats: [2] }, { chats: [3] }]);
    assert.match(d.text(), /Imported 6 chats\. 3 were already here\. Created 3 projects\./);
  });
});

test('an import that stops at a later part says what came in, not that nothing did', async () => {
  const { handler } = world({ importsThatWork: 1 });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const before = d.requests.filter((r) => r.url === '/api/workspace').length;
    await choose(d, 'export.zip', zipOf(PARTS));
    assert.equal(posts(d.requests, '/api/import/conversations').length, 2, 'it stops there');
    const said = d.q('[role="alert"]')?.textContent || '';
    assert.match(said, /Imported 2 chats\./);
    assert.match(said, /The rest could not be imported\. Choose the same file again/);
    assert.doesNotMatch(d.text(), /Nothing was added/);
    assert.ok(d.requests.filter((r) => r.url === '/api/workspace').length > before, 'the chats that came in show');
  });
});

test('a ZIP that has no conversations file gets the reader\'s own plain error', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    // The four ZIP signature bytes with nothing else: "could not be read".
    await choose(d, 'bad.zip', 'PK\u0003\u0004 and then junk that is not a real archive');
    assert.match(d.text(), /That ZIP could not be read/);
    assert.deepEqual(posts(d.requests, '/api/import/conversations'), []);
  });
});

test('the deletion warning is on the page before anything is chosen', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /Off by default/);
    assert.match(t, /deleted for good, on every device, and this cannot be undone/);
    assert.match(t, /Pinned chats are always kept\. Archived chats are not kept/);
    assert.match(t, /Export your chats first/);
  });
});

test('choosing a period asks first, says how many chats go now and that it cannot be undone; Cancel sends nothing', async () => {
  const { handler, st } = world({ preview: { 30: 2, 90: 1, 365: 0 } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(period(d, 'After 30 days'));
    await d.settle();
    const dialog = d.q('[role="alertdialog"]');
    assert.ok(dialog, 'a confirmation opened');
    assert.match(dialog.textContent, /30 days/);
    assert.match(dialog.textContent, /2 chats are that old and will be deleted right now/);
    assert.match(dialog.textContent, /for good/);
    assert.match(dialog.textContent, /cannot be undone/);
    assert.deepEqual(puts(d.requests), [], 'asking sent nothing');
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Keep my chats'));
    await d.settle();
    assert.deepEqual(puts(d.requests), []);
    assert.equal(st.days, 0);
    assert.equal(period(d, 'Never').getAttribute('aria-checked'), 'true');
  });
});

test('confirming sends the period and the count the person was shown, then reports what happened', async () => {
  const { handler, st } = world({ preview: { 30: 2, 90: 1, 365: 0 } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(period(d, 'After 30 days'));
    await d.settle();
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Turn on and delete 2'));
    await d.settle();
    assert.deepEqual(puts(d.requests).map((r) => r.body), [{ days: 30, confirmDeletes: 2 }]);
    assert.equal(st.days, 30);
    assert.match(d.text(), /Chats not touched for 30 days are now deleted automatically\. 2 chats were deleted just now\. Pinned chats are kept\./);
    assert.equal(period(d, 'After 30 days').getAttribute('aria-checked'), 'true');
  });
});

test('nothing is old enough yet: the question still asks, and says so', async () => {
  const { handler, st } = world({ preview: { 30: 2, 90: 1, 365: 0 } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(period(d, 'After 365 days'));
    await d.settle();
    assert.match(d.q('[role="alertdialog"]').textContent, /No chat is that old yet, so nothing is deleted today/);
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Turn on'));
    await d.settle();
    assert.deepEqual(puts(d.requests).map((r) => r.body), [{ days: 365, confirmDeletes: 0 }]);
    assert.equal(st.days, 365);
  });
});

test('the count is taken again when a period is chosen, not from when the page opened', async () => {
  const { handler, st } = world({ preview: { 30: 2, 90: 1, 365: 0 } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    st.previewNext = { 90: 4 };
    await d.click(period(d, 'After 90 days'));
    await d.settle();
    assert.match(d.q('[role="alertdialog"]').textContent, /4 chats are that old/);
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Turn on and delete 4'));
    await d.settle();
    assert.deepEqual(puts(d.requests).map((r) => r.body), [{ days: 90, confirmDeletes: 4 }]);
  });
});

test('switching deletion off needs no confirmation and deletes nothing', async () => {
  const { handler, st } = world({ days: 90 });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.equal(period(d, 'After 90 days').getAttribute('aria-checked'), 'true');
    await d.click(period(d, 'Never'));
    await d.settle();
    assert.equal(d.q('[role="alertdialog"]'), null);
    assert.deepEqual(puts(d.requests).map((r) => r.body), [{ days: 0, confirmDeletes: 0 }]);
    assert.equal(st.days, 0);
    assert.match(d.text(), /Automatic deletion is off\. Old chats are kept/);
  });
});

test('a failed read of the setting keeps the page, says so plainly, and switches the choices off until it loads', async () => {
  const { handler, st } = world({ failRetention: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /How long chats are kept could not be loaded/);
    assert.doesNotMatch(t, /\/api\/account|500|failed:/);
    assert.equal(period(d, 'Never').disabled, true);
    assert.match(t, /Export my chats/, 'the rest of the page still works');
    st.failRetention = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.equal(period(d, 'Never').disabled, false);
    assert.doesNotMatch(d.text(), /could not be loaded/);
  });
});

test('a failed save says so plainly and does not claim deletion is on', async () => {
  const { handler, st } = world({ failRetentionPut: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(period(d, 'After 30 days'));
    await d.settle();
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Turn on and delete 2'));
    await d.settle();
    const t = d.text();
    assert.match(t, /That did not save/);
    assert.doesNotMatch(t, /\/api\/|500|failed:|are now deleted automatically/);
    assert.equal(st.days, 0);
    assert.equal(period(d, 'Never').getAttribute('aria-checked'), 'true');
  });
});

test('archived chats are listed with where and when, and Restore brings one back unpinned', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /2 archived chats/);
    assert.match(t, /Recipe ideas/); assert.match(t, /Trip plan/);
    assert.doesNotMatch(d.q('ul[aria-label="Archived chats"]').textContent, /Weekend plans/, 'only archived chats');
    await d.click(d.q('button[aria-label="Restore Recipe ideas"]'));
    await d.settle();
    const saves = posts(d.requests, '/api/freechats');
    assert.equal(saves.length, 1);
    const restored = saves[0].body.chats.find((c) => c.id === 'c2');
    assert.equal(restored.archived, false); assert.equal(restored.pinned, false);
    assert.equal(st.chats.find((c) => c.id === 'c2').archived, false);
    assert.match(d.text(), /“Recipe ideas” is back in your chat list/);
    assert.match(d.text(), /1 archived chat\./);
  });
});

test('no archived chats: a plain empty state', async () => {
  const { handler } = world({ chats: [{ id: 'c1', title: 'Weekend plans', preview: '', updatedAt: now }] });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /No archived chats/);
  });
});

test('a failed restore says so plainly and the chat stays archived', async () => {
  const { handler, st } = world({ failRestore: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Restore Trip plan"]'));
    await d.settle();
    const t = d.text();
    assert.match(t, /That chat could not be restored/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.equal(st.chats.find((c) => c.id === 'c3').archived, true);
  });
});

test('a failed chat list says archived chats cannot be shown, and the rest of the page works', async () => {
  const { handler } = world({ failWorkspace: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /Your chats could not be loaded, so archived chats cannot be shown right now/);
    assert.doesNotMatch(t, /500/);
    assert.match(t, /Export my chats/);
  });
});

test('Settings: a member gets Your data as a page, and Privacy opens it in place of the old link to the classic page', async () => {
  const { handler } = world();
  await withDom(server, { hash: '#/settings/privacy', role: 'member', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
    await d.settle();
    assert.ok(d.q('[data-settings-section="privacy"]'), 'the Privacy page is open');
    assert.equal(d.qa('a').filter((a) => /settings\/data/.test(a.getAttribute('href') || '')).length, 0, 'no link to the classic data page');
    await d.click(d.byText('button', 'Open Your data'));
    await d.settle();
    assert.ok(d.q('[data-settings-section="your-data"]'), 'Your data opens as its own page');
    assert.match(d.text(), /Export my chats/);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
  });
});
