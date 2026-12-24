'use strict';
// Parity row E5 (docs/qa/v2-parity-matrix-2026-11-29.md): the Diary says so when its storage is down, slow or its backup is failing,
// offers the copy of an old Diary kept on the server's own disk (with the consequence in words), and reads storage only while the
// Diary is open and visible. Pure rules in src/v2/lib/diary-storage-model.ts; the screen is jsdom through Vite SSR with a fetch stub
// (not a real browser: no real layout, focus rings or network timing). Synthetic text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { world } = require('./v2-diary-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const model = () => server.ssrLoadModule('/src/v2/lib/diary-storage-model.ts');

const LEAK = /\/api\/|HTTP \d|\bboom\b|diaryUnavailable|storageLoginRejected|TypeError/;

async function open(d, hash = '#/diary') {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiarySurface } = await d.ssr('/src/v2/surfaces/Diary.tsx');
  await d.mount(d.React.createElement(DiarySurface));
  await d.settle();
}
/** The storage card, in Settings > Integrations. */
async function openKept(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiaryKept } = await d.ssr('/src/v2/surfaces/DiaryStorage.tsx');
  await d.mount(d.React.createElement(DiaryKept));
  await d.settle();
}
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const statusReads = (d) => d.requests.filter((r) => r.url === '/api/diary/storage-status').length;

// ── 1. Pure rules ──────────────────────────────────────────────────────────────────────────

test('a status read is checked, and a failed or slow read is named in plain words', async () => {
  const m = await model();
  assert.equal(m.readStatus({ mode: 'managed', backup: 'complete', lastBackedUp: 5 }).backup, 'complete');
  assert.equal(m.readStatus({ mode: 'managed' }).backup, 'not_configured', 'a missing backup reads as not connected');
  assert.equal(m.readStatus({ mode: 'odd' }), null);
  assert.equal(m.readStatus(null), null);
  assert.equal(m.healthOf(null, 0).state, 'down');
  assert.equal(m.healthOf({ mode: 'managed', backup: 'complete', lastBackedUp: null }, m.SLOW_MS + 1).state, 'slow');
  assert.equal(m.healthOf({ mode: 'managed', backup: 'complete', lastBackedUp: null }, 50).state, 'ok');
  const down = m.storageNotice({ state: 'down' });
  assert.match(down.title, /not answering/);
  assert.match(down.hint, /Check your saved files before you save an entry again/, 'classic’s own hint: look before saving again');
  assert.match(m.storageNotice({ state: 'slow', status: { mode: 'managed', backup: 'complete', lastBackedUp: null } }).title, /slowly/);
  assert.match(m.storageNotice({ state: 'ok', status: { mode: 'managed', backup: 'failed', lastBackedUp: null } }).title, /backup/i);
  assert.equal(m.storageNotice({ state: 'ok', status: { mode: 'managed', backup: 'complete', lastBackedUp: null } }), null);
  assert.equal(m.storageNotice({ state: 'checking' }), null, 'nothing is claimed before the first read answers');
  for (const n of [down, m.storageNotice({ state: 'slow', status: { mode: 'managed', backup: 'pending', lastBackedUp: null } })]) assert.doesNotMatch(JSON.stringify(n), LEAK);
});

test('the copy offer is only for an old Diary on the server’s own disk', async () => {
  const m = await model();
  assert.equal(m.showsImportOffer('legacy', 'local'), true);
  for (const kind of ['nextcloud', 'webdav', 's3', null, undefined]) assert.equal(m.showsImportOffer('legacy', kind), false, String(kind));
  assert.equal(m.showsImportOffer('managed', 'local'), false);
  assert.equal(m.readPreview({ fingerprint: '', fileCount: 1, bytes: 1, files: [] }), null);
  assert.deepEqual(m.readPreview({ fingerprint: 'x', fileCount: 1, bytes: 9, files: [{ path: 'a.md', bytes: 9 }, 5] }).files, [{ path: 'a.md', bytes: 9 }]);
  const text = m.importConsequence({ fingerprint: 'x', fileCount: 2, bytes: 420, files: [] });
  assert.match(text, /2 files/);
  assert.match(text, /Your original files are not changed or deleted/);
  assert.match(text, /new entries are saved in Noevia/);
});

// ── 2. The screen ──────────────────────────────────────────────────────────────────────────

test('storage that is fine shows no warning, and reads once (nothing keeps polling a healthy Diary)', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    assert.equal(d.qa('[role=alert]').length, 0);
    await d.settle(300);
    assert.equal(statusReads(d), 1, 'a backed-up managed Diary is read once, then only on focus');
    // Coming back into the window reads again.
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('focus')); });
    await d.settle();
    assert.equal(statusReads(d), 2);
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0, 'a member never asks an administrator route');
  });
});

test('storage that is down says so in plain words, keeps the page usable, and recovers on Check again', async () => {
  const w = world({ statusFails: true });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /Your Diary storage is not answering/);
    assert.match(alert, /Check your saved files before you save an entry again/);
    assert.doesNotMatch(alert, LEAK, 'no route name, status line or code');
    assert.ok(d.q('textarea[aria-label="Diary entry"]'), 'the writing box is still there');
    w.st.statusFails = false;
    await d.click(button(d, 'Check again'));
    await d.settle();
    assert.equal(d.qa('[role=alert]').filter((n) => /not answering/.test(n.textContent)).length, 0, 'the warning goes once storage answers');
  });
});

test('storage that answers slowly says so', async () => {
  const w = world({ statusDelayMs: 3100 });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    await d.settle(3300);
    assert.match(d.qa('[role=alert]').map((n) => n.textContent).join(' '), /answering slowly/);
  });
});

test('a failing backup is shown, with the reassurance that saves are kept', async () => {
  const w = world({ storage: { mode: 'managed', backup: 'failed', lastBackedUp: null } });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /backup of your Diary is not working/i);
    assert.match(alert, /kept in Noevia/);
  });
});

test('an old Diary on the server’s own disk is offered a copy; nothing is copied until the person confirms', async () => {
  const w = world({ storage: { mode: 'legacy', backup: 'not_configured', lastBackedUp: null }, storageKind: 'local' });
  await withDom(server, { role: 'member', hash: '#/settings/integrations', handler: w.handler }, async (d) => {
    await openKept(d);
    assert.match(d.text(), /still uses its original storage on this server/);
    await d.click(button(d, 'Look at the files to copy'));
    await d.settle();
    assert.match(d.text(), /2 files \(420 bytes\) ready to copy/);
    assert.deepEqual(w.st.importCalls, [{}], 'looking changes nothing: one request with no fingerprint');
    await d.click(button(d, 'Copy and use Noevia’s storage'));
    await d.settle();
    const dialog = d.q('[role=alertdialog]');
    assert.ok(dialog, 'a confirm opens');
    assert.match(dialog.textContent, /Your original files are not changed or deleted/);
    assert.match(dialog.textContent, /new entries are saved in Noevia/);
    assert.equal(w.st.importCalls.length, 1, 'still nothing copied');
    await d.click(d.qa('[role=alertdialog] button').find((b) => b.textContent.trim() === 'Not now'));
    await d.settle();
    assert.equal(w.st.importCalls.length, 1, 'cancel copies nothing');
    await d.click(button(d, 'Copy and use Noevia’s storage'));
    await d.settle();
    await d.click(d.qa('[role=alertdialog] button').find((b) => b.textContent.trim() === 'Copy and switch'));
    await d.settle(150);
    assert.deepEqual(w.st.importCalls.at(-1), { fingerprint: 'fp1' }, 'the copy carries the fingerprint it looked at');
    assert.match(d.text(), /Copied 2 files\. Your Diary now saves in Noevia/);
    assert.match(d.text(), /Saved in Noevia’s own storage/, 'the card re-reads the status');
  });
});

test('a Diary kept on connected storage (Nextcloud) is never offered a copy', async () => {
  const w = world({ storage: { mode: 'legacy', backup: 'not_configured', lastBackedUp: null }, storageKind: 'nextcloud' });
  await withDom(server, { role: 'member', hash: '#/settings/integrations', handler: w.handler }, async (d) => {
    await openKept(d);
    assert.equal(button(d, 'Look at the files to copy'), undefined);
    assert.match(d.text(), /nothing to copy here/);
    assert.equal(d.qa('[role=note]').filter((n) => /original storage/.test(n.textContent)).length, 0);
  });
});

test('a failed look or copy shows a fixed plain sentence, never the server’s words', async () => {
  const w = world({ storage: { mode: 'legacy', backup: 'not_configured', lastBackedUp: null }, storageKind: 'local', importFails: true });
  await withDom(server, { role: 'member', hash: '#/settings/integrations', handler: w.handler }, async (d) => {
    await openKept(d);
    await d.click(button(d, 'Look at the files to copy'));
    await d.settle();
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /Could not look at the old files right now\. Nothing was copied/);
    assert.doesNotMatch(alert, LEAK);
  });
});

test('an old Diary on the server’s own disk: the Diary says so by itself, and its button opens Settings > Integrations', async () => {
  const w = world({ storage: { mode: 'legacy', backup: 'not_configured', lastBackedUp: null }, storageKind: 'local' });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const note = d.qa('[role=note]').find((n) => /original storage/.test(n.textContent));
    await d.click(note.querySelector('button'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/settings/integrations');
  });
});
