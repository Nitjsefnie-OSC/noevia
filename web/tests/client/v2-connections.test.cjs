'use strict';
// G9 storage sign-in, G10 Google Drive and Nextcloud, G12 AI services and ChatGPT (docs/qa/v2-parity-matrix-2026-11-29.md): Settings > Integrations.
// jsdom through Vite SSR with a fetch stub that records every request (not a real browser: no layout, no real pop-up, no real sign-in).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CODE = 'GDRV-4821-XYZ';
const TOOLS = [
  { name: 'drive_list', label: 'List files', write: false, mode: 'allow' },
  { name: 'drive_read', label: 'Read a file', write: false, mode: 'ask' },
  { name: 'drive_save', label: 'Save a file', write: true, mode: 'ask' },
];

function world(over = {}) {
  const st = {
    drive: { id: 'gdrive', state: 'disconnected', email: null, tools: TOOLS, backup: null }, nc: { id: 'nextcloud', state: 'connected', account: 'sam', baseUrl: 'https://cloud.example.com', boxes: [{ id: 'files', label: 'Nextcloud files', toolCount: 2 }], tools: [{ name: 'nc_list', label: 'List folders', write: false, mode: 'allow' }, { name: 'nc_write', label: 'Write a file', write: true, mode: 'ask' }] },
    noNextcloud: false, failConnectors: false, failConnect: false, failPolicy: false,
    storage: { kind: 'nextcloud', baseUrl: 'https://cloud.example.com/remote.php/dav', username: 'sam', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: true },
    ncPending: 2, ncStartError: null, ncPollError: null, saveError: null,
    providers: [
      { id: 'p-default', label: 'Local engine', baseUrl: 'http://engine:8080/v1', isDefault: true },
      { id: 'p1', label: 'My OpenAI', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…ab12', defaultModel: 'gpt-x' },
      { id: 'p-shared', label: 'House service', baseUrl: 'http://house:9/v1', shared: true },
      { id: 'p-gpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.invalid', kind: 'chatgpt-oauth' },
    ],
    testError: null, flags: { chatgptOAuth: true }, gpt: { state: 'disconnected' }, gptPolls: 0, gptStartError: false, seq: 0, ...over,
  };
  const handler = (rel, method, body) => {
    let m;
    if (rel === '/api/connectors') return st.failConnectors ? json({ error: 'HTTP 500 /api/connectors' }, 500) : { connectors: [st.drive, ...(st.noNextcloud ? [] : [st.nc])] };
    if (rel === '/api/connectors/gdrive/connect' && method === 'POST') {
      if (st.failConnect) return json({ error: 'boom /api/connectors/gdrive/connect' }, 500);
      st.drive = { ...st.drive, state: 'pending', userCode: CODE, verificationUrl: 'https://www.google.com/device' };
      return st.drive;
    }
    if (rel === '/api/connectors/gdrive/disconnect' && method === 'POST') { st.drive = { ...st.drive, state: 'disconnected', email: null, userCode: undefined }; return st.drive; }
    if (rel === '/api/connectors/gdrive/policy' && method === 'PUT') {
      if (st.failPolicy) return json({ error: 'nope' }, 500);
      st.drive = { ...st.drive, tools: st.drive.tools.map((t) => (body.tools.includes(t.name) ? { ...t, mode: body.mode } : t)) };
      return st.drive;
    }
    if (rel === '/api/connectors/gdrive/backup-copy' && method === 'PUT') { st.drive = { ...st.drive, backup: { ...st.drive.backup, copyEnabled: body.enabled } }; return st.drive; }
    if (rel === '/api/admin/offsite-backup/google/connect' && method === 'POST') { st.claims = (st.claims || 0) + 1; st.drive = { ...st.drive, backup: null }; return { configured: true, state: 'pending', userCode: 'CLAIM-7731', verificationUrl: 'https://www.google.com/device' }; }
    if (rel === '/api/connectors/nextcloud/policy' && method === 'PUT') { st.nc = { ...st.nc, tools: st.nc.tools.map((t) => (body.tools.includes(t.name) ? { ...t, mode: body.mode } : t)) }; return st.nc; }
    if (rel === '/api/integrations/storage' && method === 'GET') return st.storage;
    if (rel === '/api/integrations/storage' && method === 'PUT') {
      if (st.saveError) return json({ error: 'raw server words', code: st.saveError }, 401);
      // The server's rule: no password keeps the saved one only for the same kind, address and username.
      if (body.kind !== 'local' && !body.secret && !(st.storage.secretConfigured && ['kind', 'baseUrl', 'username'].every((k) => body[k] === st.storage[k]))) return json({ error: 'raw server words', code: 'storageSecretRequired' }, 400);
      st.storage = { kind: body.kind, baseUrl: body.baseUrl, username: body.username, corpusRoot: body.corpusRoot, secretConfigured: !!body.secret || st.storage.secretConfigured };
      return st.storage;
    }
    if (rel.startsWith('/api/integrations/storage/files')) {
      if (st.browseError) return json({ error: st.browseError }, 502);
      const at = decodeURIComponent(rel.slice('/api/integrations/storage/files'.length)).replace(/^\//, '');
      const dir = (path) => ({ name: path.split('/').pop(), path, isDir: true, size: null, ext: '' });
      return { entries: { '': [dir('Alpha'), dir('Noevia'), { name: 'loose.md', path: 'loose.md', isDir: false, size: 3, ext: '.md' }], Noevia: [dir('Noevia/Diary'), dir('Noevia/Pages & more')] }[at] ?? [] };
    }
    if (rel === '/api/integrations/storage/test' && method === 'POST') return st.saveError ? json({ error: 'HTTP 401 /api/integrations/storage/test', code: st.saveError }, 401) : { ok: true };
    if (rel === '/api/integrations/storage/former-folder' && method === 'POST') {
      if (st.formerError) return json({ error: 'raw server words' }, 503);
      st.storage = { ...st.storage, formerFolders: st.storage.formerFolders.filter((f) => f.id !== body.id) };
      return st.storage;
    }
    if (rel === '/api/integrations/storage/space' && method === 'POST') return st.space ? st.space(body) : json({ error: 'raw server words', code: 'storageSpaceNotOffered' }, 404);
    if (rel === '/api/integrations/storage/nextcloud/start' && method === 'POST') {
      if (st.ncStartError) return json({ error: 'raw words', code: st.ncStartError.code, reason: st.ncStartError.reason, retryAfter: st.ncStartError.retryAfter }, 400);
      return { flowId: 'flow-secret-1', loginUrl: 'https://cloud.example.com/index.php/login/flow/abc', expiresAt: Date.now() + 600000 };
    }
    if (rel === '/api/integrations/storage/nextcloud/poll' && method === 'POST') {
      if (st.ncPollError) return json({ error: 'raw words', code: st.ncPollError }, 400);
      if (st.ncPending-- > 0) return new Response('{}', { status: 202, headers: { 'content-type': 'application/json' } });
      st.storage = { kind: 'nextcloud', baseUrl: 'https://cloud.example.com/remote.php/dav', username: 'sam', corpusRoot: body.corpusRoot || 'Noevia/Diary', secretConfigured: true };
      return st.storage;
    }
    if (rel === '/api/integrations/storage/nextcloud/cancel' && method === 'POST') return { cancelled: true };
    if (rel === '/api/features') return { flags: st.flags };
    if (rel === '/api/providers/chatgpt' && method === 'GET') return st.gpt;
    if (rel === '/api/providers/chatgpt' && method === 'DELETE') { st.gpt = { state: 'disconnected' }; return { ok: true }; }
    if (rel === '/api/providers/chatgpt/models') return { models: ['gpt-a', 'gpt-b'] };
    if (rel === '/api/providers/chatgpt/device' && method === 'POST') return st.gptStartError ? json({ error: 'HTTP 502 /api/providers/chatgpt/device' }, 502) : { loginId: 'login-1', userCode: 'ABCD-EFGH', verificationUrl: 'https://auth.openai.com/codex/device', interval: 1, expiresAt: Date.now() + 600000 };
    if (rel === '/api/providers/chatgpt/device/poll' && method === 'POST') { if (++st.gptPolls < 2) return { state: 'pending', interval: 1 }; st.gpt = { state: 'connected', account: { email: 'sam@example.com', plan: 'Plus' } }; return { state: 'connected' }; }
    if (rel === '/api/providers/chatgpt/device/cancel' && method === 'POST') return { ok: true };
    if (rel === '/api/providers' && method === 'GET') return { providers: st.providers };
    if (rel === '/api/providers/test' && method === 'POST') return st.testError ? json({ error: 'HTTP 401 /api/providers/test' }, 401) : { ok: true, models: ['m1'] };
    if (rel === '/api/providers' && method === 'POST') { const p = { id: `p-new${++st.seq}`, label: body.label, baseUrl: body.baseUrl, shared: body.shared, defaultModel: body.defaultModel }; st.providers = [...st.providers, p]; return p; }
    if ((m = /^\/api\/providers\/([^/]+)$/.exec(rel)) && method === 'DELETE') { st.providers = st.providers.filter((p) => p.id !== m[1]); return { ok: true }; }
    if ((m = /^\/api\/providers\/([^/]+)$/.exec(rel)) && method === 'PUT') { st.providers = st.providers.map((p) => (p.id === m[1] ? { ...p, label: body.label, baseUrl: body.baseUrl } : p)); return st.providers.find((p) => p.id === m[1]); }
    return undefined;
  };
  return { st, handler };
}

const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const dialogButton = (d, text) => d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === text);
const adminCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/admin/'));
const stored = (d) => { const out = []; for (const store of [d.w.localStorage, d.w.sessionStorage]) for (let i = 0; i < store.length; i++) out.push(store.key(i), store.getItem(store.key(i))); return out.join('\n'); };
const fakeTab = (d) => { const tab = { opener: 'x', closed: false, location: { href: '' }, close() { this.closed = true; } }; const opened = []; d.w.open = (...a) => { opened.push(a); return tab; }; return { tab, opened }; };
async function fresh(d) { (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); d.w.localStorage.clear(); }
async function openConnectors(d, props = {}) { await fresh(d); const { ConnectorsSection } = await d.ssr('/src/v2/shell/ConnectorsSection.tsx'); await d.mount(d.React.createElement(ConnectorsSection, props)); await d.settle(); }

// ── 1. Pure rules ────────────────────────────────────────────────────────────────────────────

test('the Nextcloud sign-in address is cleaned the way classic does it, and only https is offered', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');
  assert.equal(m.nextcloudSignInAddress('https://cloud.example.com/remote.php/dav/files/sam'), 'https://cloud.example.com');
  assert.equal(m.nextcloudSignInAddress('https://example.com/nc/index.php/apps/files'), 'https://example.com/nc');
  assert.equal(m.nextcloudSignInAddress('http://internal:8080/remote.php/dav'), '', 'a plain-http address starts empty');
  assert.equal(m.nextcloudSignInAddress('https://sam:pw@cloud.example.com'), '', 'an address with a login in it is not reused');
  assert.equal(m.nextcloudSignInAddress('nonsense'), '');
  assert.equal(m.looksLikeNextcloud('https://x.example/remote.php/dav/files/sam'), true);
  assert.equal(m.looksLikeNextcloud('https://x.example/dav'), false);
  assert.equal(m.canStartSignIn('https://a.b', false, false), true);
  assert.equal(m.canStartSignIn('', false, false), false);
  assert.equal(m.canStartSignIn('https://a.b', true, false), false, 'a sign-in already open blocks a second');
});

test('a Nextcloud or storage failure is worded from its code, never from the server\'s text', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');
  assert.match(m.nextcloudProblem({ code: 'nextcloudHttpsRequired' }), /https/);
  assert.match(m.nextcloudProblem({ code: 'nextcloudUnreachable', reason: 'timeout' }), /too long/);
  assert.match(m.nextcloudProblem({ code: 'nextcloudUnreachable', reason: 'redirect' }), /somewhere else/);
  assert.match(m.nextcloudProblem({ code: 'nextcloudNotFound' }), /does not look like a Nextcloud/);
  assert.match(m.nextcloudProblem({ code: 'nextcloudThrottled', retryAfter: 120 }), /2 minutes/);
  assert.match(m.nextcloudProblem({ code: 'nextcloudFlowExpired' }), /too long/);
  assert.match(m.nextcloudProblem(new Error('HTTP 500 /api/integrations/storage/nextcloud/start')), /did not work/);
  assert.match(m.storageProblem({ code: 'storageLoginRejected' }, 'save'), /did not accept that username and password/);
  assert.match(m.storageProblem(new Error('boom'), 'test'), /The test did not work/);
  assert.match(m.savedNote({ warningCode: 'storageUnverified', reason: 'timeout' }, 'Saved.'), /took too long/);
  assert.match(m.savedNote({ warningCode: 'storageThrottled', retryAfter: 60 }, 'Saved.'), /a minute/);
  assert.equal(m.savedNote({}, 'Saved.'), 'Saved.');
  const unchecked = (kind, folder) => m.savedNote({ kind, warningCode: 'storageUnverified', reason: 'network' }, 'Saved.', folder);
  assert.match(unchecked('webdav', false), /Try Test connection/, 'the button is right there');
  for (const [kind, folder] of [['webdav', true], ['nextcloud', true], ['nextcloud', false]]) assert.match(unchecked(kind, folder), /Open “Change folder” to see whether the folder is there/, `${kind} ${folder}`);
  assert.match(unchecked('s3', true), /Open “Change connection”, then “Test connection”/, 'S3 has no folder list, and its button is behind another');
  assert.match(unchecked('s3', false), /Try Test connection/);
});

test('tool choices: a write never gets Allow, groups are searchable, a shared mode is found', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');
  assert.deepEqual(m.modesFor(true), ['ask', 'block']);
  assert.deepEqual(m.modesFor(false), ['allow', 'ask', 'block']);
  assert.deepEqual(m.groupTools(TOOLS).map((g) => [g.id, g.tools.length]), [['read', 2], ['write', 1]]);
  assert.deepEqual(m.groupTools(TOOLS, 'save').map((g) => g.id), ['write']);
  assert.equal(m.sharedMode(TOOLS.slice(0, 2)), null);
  assert.equal(m.sharedMode([TOOLS[1], TOOLS[2]]), 'ask');
  assert.deepEqual(m.toolCounts([...TOOLS, { name: 'x', label: 'x', write: false, mode: 'block' }]), { read: 2, write: 1, blocked: 1 });
});

test('the provider form checks itself before sending anything', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');
  const ok = { label: 'A', baseUrl: 'https://api.example.com/v1', apiKey: '', defaultModel: '', contextTokens: '' };
  assert.equal(m.providerProblem(ok), null);
  assert.match(m.providerProblem({ ...ok, label: ' ' }), /name/);
  assert.match(m.providerProblem({ ...ok, baseUrl: 'not an address' }), /web address/);
  assert.match(m.providerProblem({ ...ok, contextTokens: '12' }), /between 2,048 and 2,000,000/);
  assert.equal(m.parseContextInput('32 768'), 32768);
  assert.equal(m.parseContextInput(''), null);
  assert.equal(m.parseContextInput('abc'), 'invalid');
  assert.match(m.providerProblem({ ...ok, baseUrl: 'https://other.example/v1' }, { baseUrl: 'https://api.example.com/v1', apiKeyMasked: 'sk-…1' }), /different server/, 'a saved key never follows a provider to another origin');
  assert.equal(m.providerProblem({ ...ok, baseUrl: 'https://other.example/v1', apiKey: 'new' }, { baseUrl: 'https://api.example.com/v1', apiKeyMasked: 'sk-…1' }), null);
  assert.equal(m.isNvidiaHost('https://integrate.api.nvidia.com/v1'), true);
  assert.equal(m.isNvidiaHost('https://notnvidia.com/v1'), false);
});

// ── 2. Google Drive ──────────────────────────────────────────────────────────────────────────

test('Google Drive: connect opens Google, shows the code in the page only, turns Connected by itself, and Disconnect asks first', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    const { tab, opened } = fakeTab(d);
    await openConnectors(d, { pollMs: 25 });
    assert.match(d.text(), /Google Drive/);
    assert.match(d.text(), /Not connected/);
    await d.click(button(d, 'Connect Google Drive'));
    await d.settle(10);
    assert.equal(opened.length, 1, 'the tab is opened inside the click');
    assert.equal(tab.location.href, 'https://www.google.com/device');
    assert.equal(tab.opener, null);
    assert.match(d.text(), new RegExp(CODE));
    assert.match(d.text(), /Waiting for Google/);
    assert.equal(d.requests.filter((r) => r.url === '/api/connectors/gdrive/connect').length, 1);
    assert.ok(!stored(d).includes(CODE), 'the code is never written to browser storage');
    // The person approves in Google; the page notices without a click.
    st.drive = { ...st.drive, state: 'connected', email: 'sam@gmail.com', userCode: undefined };
    await d.settle(120);
    assert.match(d.text(), /Connected as sam/);
    assert.ok(!d.text().includes(CODE), 'the code is gone once it is connected');
    // Disconnect: nothing is sent until the confirm, and it names the consequence.
    const before = d.requests.length;
    await d.click(button(d, 'Disconnect'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Files already in Drive are not touched/);
    assert.equal(d.requests.slice(before).filter((r) => r.method !== 'GET').length, 0);
    await d.click(dialogButton(d, 'Keep it connected'));
    assert.equal(d.requests.slice(before).filter((r) => r.url.includes('disconnect')).length, 0);
    await d.click(button(d, 'Disconnect'));
    await d.click(dialogButton(d, 'Disconnect'));
    await d.settle();
    assert.equal(d.requests.filter((r) => r.url === '/api/connectors/gdrive/disconnect').length, 1);
    assert.match(d.text(), /Not connected/);
  });
});

test('Google Drive: Cancel while waiting ends the sign-in; a failed start says so in a fixed sentence and closes the tab', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    const { tab } = fakeTab(d);
    await openConnectors(d, { pollMs: 60000 });
    st.failConnect = true;
    await d.click(button(d, 'Connect Google Drive'));
    await d.settle();
    assert.equal(tab.closed, true, 'the empty tab is closed again');
    assert.match(d.q('[role="alert"]').textContent, /Google Drive could not be connected/);
    assert.ok(!d.text().includes('/api/'), 'no route name is shown');
    assert.ok(!d.text().includes('boom'), 'no server text is shown');
    st.failConnect = false;
    await d.click(button(d, 'Connect Google Drive'));
    await d.settle();
    await d.click(button(d, 'Cancel'));
    await d.settle();
    assert.equal(d.requests.filter((r) => r.url === '/api/connectors/gdrive/disconnect').length, 1);
    assert.match(d.text(), /Not connected/);
  });
});

test('Google Drive: tool choices send the same body as classic, a write has no Allow, and a failed save says so', async () => {
  const { st, handler } = world({ drive: { id: 'gdrive', state: 'connected', email: 'sam@gmail.com', tools: TOOLS, backup: null } });
  await withDom(server, { handler }, async (d) => {
    await openConnectors(d);
    await d.click(button(d, 'Choose what each tool may do'));
    assert.match(d.text(), /Looking things up/);
    assert.match(d.text(), /Changing things/);
    const writeRow = d.qa('[role="radiogroup"]').find((g) => g.getAttribute('aria-label').includes('Save a file'));
    assert.deepEqual([...writeRow.querySelectorAll('[role="radio"]')].map((b) => b.textContent), ['Ask me first', 'Block'], 'writes cannot be allowed outright');
    const readRow = d.qa('[role="radiogroup"]').find((g) => g.getAttribute('aria-label').includes('Read a file'));
    await d.click([...readRow.querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Block'));
    await d.settle();
    const put = d.requests.find((r) => r.url === '/api/connectors/gdrive/policy');
    assert.deepEqual(put.body, { tools: ['drive_read'], mode: 'block' });
    assert.equal(st.drive.tools.find((t) => t.name === 'drive_read').mode, 'block');
    st.failPolicy = true;
    const first = d.qa('[role="radiogroup"]').find((g) => g.getAttribute('aria-label').includes('List files'));
    await d.click([...first.querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Ask me first'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /That choice did not save/);
    d.q('input[aria-label="Find a tool"]');
    await d.setValue(d.q('input[aria-label="Find a tool"]'), 'save');
    assert.ok(!d.text().includes('List files'), 'the search narrows the list');
  });
});

test('Google Drive backup copy is the administrator\'s switch only; a member never sees it and sends no admin request', async () => {
  const drive = { id: 'gdrive', state: 'connected', email: 'sam@gmail.com', tools: TOOLS, backup: { enabled: true, copyEnabled: false, copy: null, lastBackup: null } };
  for (const [role, sees] of [['admin', true], ['member', false]]) {
    const { st, handler } = world({ drive: { ...drive } });
    await withDom(server, { role, handler }, async (d) => {
      await openConnectors(d);
      assert.equal(/Copy this server's backups to Drive/.test(d.text()), sees, role);
      if (sees) {
        await d.click(d.q('button[role="switch"][aria-label="Copy this server\'s backups to Drive"]'));
        await d.settle();
        assert.deepEqual(d.requests.find((r) => r.url === '/api/connectors/gdrive/backup-copy').body, { enabled: true });
        assert.equal(st.drive.backup.copyEnabled, true);
      }
      assert.equal(adminCalls(d).length, 0, `${role} sends no /api/admin/*`);
    });
  }
});

test('Google Drive that the server has not set up says who to ask, and an unreadable list keeps the page with Try again', async () => {
  const w = world({ drive: { id: 'gdrive', state: 'not-configured', email: null, tools: [], backup: null }, noNextcloud: true });
  await withDom(server, { role: 'member', handler: w.handler }, async (d) => {
    await openConnectors(d);
    assert.match(d.text(), /Ask an administrator/);
    assert.ok(!/GOOGLE_OAUTH|client id/i.test(d.text()), 'no setting name for a member');
    assert.equal(d.qa('button').some((b) => b.textContent.includes('Connect Google Drive')), false);
  });
  const f = world({ failConnectors: true });
  await withDom(server, { handler: f.handler }, async (d) => {
    await openConnectors(d);
    assert.match(d.q('[role="alert"]').textContent, /could not be loaded/);
    assert.ok(!d.text().includes('/api/'));
    f.st.failConnectors = false;
    await d.click(button(d, 'Try again'));
    await d.settle();
    assert.match(d.text(), /Google Drive/);
  });
});

// #189: the backup slot is the owner's full block, or flags only for another administrator, or null. A flags object is never a dead "Off" switch.
const OWNER = { copyEnabled: false, copy: null, lastBackup: null };
const UNCLAIMED = { unclaimed: true, unreadable: false };
const UNREADABLE = { unclaimed: false, unreadable: true };
const PERSONAL = (backup) => ({ id: 'gdrive', state: 'connected', email: 'sam@gmail.com', tools: TOOLS, backup });
const SWITCH = 'button[role="switch"][aria-label="Copy this server\'s backups to Drive"]';
const CLAIM_NOTICE = /backup Drive has no owner/;
const UNREADABLE_LINE = /backup Drive cannot be reached/;
const claimCalls = (d) => d.requests.filter((r) => r.url === '/api/admin/offsite-backup/google/connect' && r.method === 'POST');

test('the backup slot parser keeps the owner block and the flags-only answer apart (#189)', async () => {
  const m = await server.ssrLoadModule('/src/v2/data/connections-api.ts');
  assert.deepEqual(m.driveBackup({ copyEnabled: true, copy: { state: 'ok', at: 5 }, lastBackup: { at: 9, uploadedBytes: 12 } }),
    { kind: 'owner', copyEnabled: true, copy: { state: 'ok', at: 5 }, lastBackup: { at: 9, uploadedBytes: 12 } });
  assert.deepEqual(m.driveBackup({ copyEnabled: false }), { kind: 'owner', copyEnabled: false, copy: null, lastBackup: null });
  assert.deepEqual(m.driveBackup(UNCLAIMED), { kind: 'flags', unclaimed: true, unreadable: false }, 'flags are not read as a switch that is off');
  assert.deepEqual(m.driveBackup(UNREADABLE), { kind: 'flags', unclaimed: false, unreadable: true });
  assert.equal(m.driveBackup({ unclaimed: false, unreadable: false }), null, 'nothing to report is nothing shown');
  assert.equal(m.driveBackup(null), null);
  assert.equal(m.driveBackup('x'), null);
});

test('an administrator with a personal Drive and an ownerless backup slot sees no copy switch, the plain disconnect wording, and Claim backup (#189)', async () => {
  const { handler } = world({ drive: PERSONAL(UNCLAIMED) });
  await withDom(server, { handler }, async (d) => {
    fakeTab(d);
    await openConnectors(d);
    assert.match(d.text(), /Connected as sam/);
    assert.equal(!!d.q(SWITCH), false, 'no dead copy switch');
    assert.ok(!/Off\. Backups stay where they are/.test(d.text()));
    assert.match(d.text(), CLAIM_NOTICE);
    assert.equal(!!button(d, 'Claim backup'), true, 'claim is offered beside a personal Drive');
    await d.click(button(d, 'Disconnect'));
    const body = d.q('[role="alertdialog"]').textContent;
    assert.match(body, /Files already in Drive are not touched/);
    assert.ok(!/backup copy to Drive also stops/.test(body), 'the backup-owner wording is not shown');
  });
});

test('Drive not connected with an ownerless backup slot: Claim backup posts the admin connect route and shows the Google code (#189)', async () => {
  const { st, handler } = world({ drive: { id: 'gdrive', state: 'disconnected', email: null, tools: TOOLS, backup: UNCLAIMED } });
  await withDom(server, { handler }, async (d) => {
    const { tab, opened } = fakeTab(d);
    await openConnectors(d, { pollMs: 60000 });
    assert.match(d.text(), CLAIM_NOTICE);
    assert.equal(d.q('[data-backup-slot]').getAttribute('data-backup-slot'), 'unclaimed');
    await d.click(button(d, 'Claim backup'));
    await d.settle(10);
    assert.equal(claimCalls(d).length, 1, 'one POST to the admin claim route');
    assert.equal(st.claims, 1);
    assert.equal(d.requests.filter((r) => r.url === '/api/connectors/gdrive/connect').length, 0, 'claiming does not start a personal Drive');
    assert.equal(opened.length, 1, 'Google opens inside the click');
    assert.equal(tab.location.href, 'https://www.google.com/device');
    assert.match(d.text(), /CLAIM-7731/, 'the code stays on screen even after the server stops flagging the slot');
    assert.ok(!stored(d).includes('CLAIM-7731'), 'the code is never written to browser storage');
  });
  const f = world({ drive: { id: 'gdrive', state: 'disconnected', email: null, tools: TOOLS, backup: UNCLAIMED } });
  const failing = (rel, method, body) => (rel === '/api/admin/offsite-backup/google/connect' ? json({ error: 'boom /api/admin' }, 500) : f.handler(rel, method, body));
  await withDom(server, { handler: failing }, async (d) => {
    const { tab } = fakeTab(d);
    await openConnectors(d, { pollMs: 60000 });
    await d.click(button(d, 'Claim backup'));
    await d.settle();
    assert.equal(tab.closed, true);
    const alerts = d.qa('[role="alert"]').map((n) => n.textContent).join('\n');
    assert.match(alerts, /backup Drive could not be claimed/);
    assert.ok(!d.text().includes('boom') && !d.text().includes('/api/'), 'no server text');
  });
});

test('an unreadable backup slot shows an error line and the same claim action (#189)', async () => {
  for (const drive of [{ id: 'gdrive', state: 'disconnected', email: null, tools: TOOLS, backup: UNREADABLE }, PERSONAL(UNREADABLE)]) {
    const { handler } = world({ drive });
    await withDom(server, { handler }, async (d) => {
      fakeTab(d);
      await openConnectors(d, { pollMs: 60000 });
      const alert = d.qa('[role="alert"]').find((n) => UNREADABLE_LINE.test(n.textContent));
      assert.equal(!!alert, true, `${drive.state}: error line`);
      assert.equal(!!d.q(SWITCH), false);
      await d.click(button(d, 'Claim backup'));
      await d.settle(10);
      assert.equal(claimCalls(d).length, 1);
    });
  }
});

test('the owner block still shows the copy switch and the backup disconnect wording; members and null see no slot at all (#189)', async () => {
  const own = world({ drive: PERSONAL(OWNER) });
  await withDom(server, { handler: own.handler }, async (d) => {
    await openConnectors(d);
    assert.equal(!!d.q(SWITCH), true, 'owner sees the switch');
    assert.equal(!!d.q('[data-backup-slot]'), false);
    assert.ok(!button(d, 'Claim backup'));
    await d.click(button(d, 'Disconnect'));
    assert.match(d.q('[role="alertdialog"]').textContent, /backup copy to Drive also stops/);
  });
  for (const [role, backup] of [['member', UNCLAIMED], ['member', null], ['admin', null]]) {
    for (const state of ['connected', 'disconnected']) {
      const { handler } = world({ drive: { ...PERSONAL(backup), state, email: state === 'connected' ? 'sam@gmail.com' : null } });
      await withDom(server, { role, handler }, async (d) => {
        await openConnectors(d);
        const where = `${role}/${state}/${JSON.stringify(backup)}`;
        assert.equal(!!d.q(SWITCH), false, where);
        assert.equal(!!d.q('[data-backup-slot]'), false, where);
        assert.ok(!CLAIM_NOTICE.test(d.text()) && !UNREADABLE_LINE.test(d.text()), where);
        assert.ok(!button(d, 'Claim backup'), where);
        assert.equal(adminCalls(d).length, 0, where);
      });
    }
  }
});

// ── 3. Storage sign-in ───────────────────────────────────────────────────────────────────────

async function openStorage(d, props = {}) { await fresh(d); const { StorageSection } = await d.ssr('/src/v2/shell/StorageSection.tsx'); await d.mount(d.React.createElement(StorageSection, props)); await d.settle(); }

test('Storage: an expired Nextcloud sign-in is repaired in v2 through the same start, poll and save calls, and nothing secret is stored', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    const { tab, opened } = fakeTab(d);
    await openStorage(d, { pollMs: 20 });
    assert.match(d.text(), /Nextcloud/);
    assert.match(d.text(), /Sign in again/, 'the repair is a button, not a link to another page');
    assert.equal(d.qa('a').filter((a) => (a.getAttribute('href') || '').startsWith('/')).length, 0, 'no link to another page');
    await d.click(button(d, 'Sign in again'));
    assert.equal(d.q('select[aria-label="Where to keep files"]').value, 'nextcloud');
    assert.equal(d.q('input[type="url"]').value, 'https://cloud.example.com', 'the saved WebDAV address is cleaned for sign-in');
    await d.click(button(d, 'Sign in again'));
    await d.settle(10);
    assert.deepEqual(d.requests.find((r) => r.url.endsWith('/nextcloud/start')).body, { baseUrl: 'https://cloud.example.com' });
    assert.equal(opened.length, 1);
    assert.equal(tab.location.href, 'https://cloud.example.com/index.php/login/flow/abc');
    assert.match(d.text(), /Waiting|Sign in there/);
    assert.ok(button(d, 'Cancel sign-in'));
    await d.settle(200);
    const polls = d.requests.filter((r) => r.url.endsWith('/nextcloud/poll'));
    assert.ok(polls.length >= 3, 'asked until Nextcloud handed the password over');
    assert.deepEqual(polls[0].body, { flowId: 'flow-secret-1', corpusRoot: 'Noevia/Diary' });
    assert.match(d.text(), /Signed in to Nextcloud as sam/);
    assert.ok(!stored(d).includes('flow-secret-1'), 'the pending sign-in is never written to browser storage');
    assert.ok(!stored(d).includes('login/flow'));
  });
});

test('Storage: Cancel ends the sign-in on the server; a refused start and an expired sign-in read as fixed sentences', async () => {
  const { st, handler } = world({ ncPending: 99 });
  await withDom(server, { handler }, async (d) => {
    fakeTab(d);
    await openStorage(d, { pollMs: 20 });
    await d.click(button(d, 'Sign in again'));
    await d.click(button(d, 'Sign in again'));
    await d.settle(10);
    await d.click(button(d, 'Cancel sign-in'));
    await d.settle(40);
    assert.deepEqual(d.requests.find((r) => r.url.endsWith('/nextcloud/cancel')).body, { flowId: 'flow-secret-1' });
    assert.ok(button(d, 'Sign in again'));
    st.ncStartError = { code: 'nextcloudUnreachable', reason: 'timeout' };
    await d.click(button(d, 'Sign in again'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /took too long to answer/);
    assert.ok(!d.text().includes('raw words'));
    st.ncStartError = null; st.ncPollError = 'nextcloudFlowExpired';
    await d.click(button(d, 'Sign in again'));
    await d.settle(80);
    assert.match(d.q('[role="alert"]').textContent, /took too long and was closed/);
  });
});

test('Storage: a WebDAV save sends the secret once, clears the box, and a rejected login has its own sentence', async () => {
  const { st, handler } = world({ storage: { kind: 'webdav', baseUrl: 'https://dav.example.com/files', username: 'sam', corpusRoot: 'Notes', secretConfigured: true } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    const pw = d.q('input[type="password"]');
    await d.setValue(pw, 'new-app-password-77');
    await d.click(button(d, 'Test connection'));
    await d.settle();
    assert.equal(d.requests.find((r) => r.url === '/api/integrations/storage/test').body.secret, 'new-app-password-77');
    assert.match(d.text(), /It works/);
    st.saveError = 'storageLoginRejected';
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /did not accept that username and password/);
    assert.ok(!d.text().includes('raw server words'));
    st.saveError = null;
    await d.click(button(d, 'Save'));
    await d.settle();
    const put = d.requests.filter((r) => r.url === '/api/integrations/storage' && r.method === 'PUT').pop();
    assert.equal(put.body.secret, 'new-app-password-77');
    assert.equal(d.q('input[type="password"]').value, '', 'the box is cleared after saving');
    assert.ok(!stored(d).includes('new-app-password-77'), 'the secret is never kept in browser storage');
    assert.match(d.text(), /Saved\./);
  });
});

const DAV = { kind: 'webdav', baseUrl: 'https://dav.example.com/files', username: 'sam', corpusRoot: 'Noevia/Diary', secretConfigured: true };
const puts = (d) => d.requests.filter((r) => r.url === '/api/integrations/storage' && r.method === 'PUT');

// sbstndalton/noevia#4500: "Find my address" asks the storage server for the address of the account's own space.
const SPACE = 'https://dav.example.com/dav/spaces/qa-made-up';
const spaces = (d) => d.requests.filter((r) => r.url === '/api/integrations/storage/space');
const addressBox = (d) => d.qa('label').find((l) => l.textContent.startsWith('WebDAV address')).querySelector('input');
const nameBox = (d) => d.qa('label').find((l) => l.textContent.startsWith('Username')).querySelector('input');

test('Storage: Find my address asks only when pressed, fills the address and nothing else, and saves nothing', async () => {
  const { st, handler } = world({ storage: { ...DAV } });
  st.space = () => ({ webDavUrl: SPACE });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    await d.setValue(d.q('input[type="password"]'), 'made-up-77');
    await d.settle();
    assert.equal(d.q('[data-storage-elsewhere]'), null);
    assert.equal(spaces(d).length, 0, 'nothing is looked up before the press');
    await d.click(button(d, 'Find my address'));
    await d.settle();
    assert.equal(spaces(d).length, 1);
    const { kind, baseUrl, username, secret, useSavedSecret } = spaces(d)[0].body;
    assert.deepEqual({ kind, baseUrl, username, secret, useSavedSecret }, { kind: 'webdav', baseUrl: DAV.baseUrl, username: 'sam', secret: 'made-up-77', useSavedSecret: false });
    assert.equal(addressBox(d).value, SPACE);
    assert.equal(nameBox(d).value, 'sam');
    assert.equal(d.q('input[type="password"]').value, 'made-up-77', 'the typed password stays for Save');
    assert.match(d.text(), /Address filled in\. Press Save to keep it\./);
    assert.equal(puts(d).length, 0, 'nothing is saved');
    assert.ok(d.q('[data-storage-elsewhere]'), 'a new address is another place: said before Save');
    assert.doesNotMatch(d.text(), /Enter it again/, 'the password is typed already');
    assert.ok(!stored(d).includes('made-up-77'));
    await d.click(button(d, 'Find my address'));
    await d.settle();
    assert.match(d.text(), /This is already your address\./);
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d).length, 1);
    assert.equal(puts(d)[0].body.baseUrl, SPACE);
  });
});

test('Storage: Find my address uses the saved password under the same rule as Test, and says when it may not', async () => {
  const { st, handler } = world({ storage: { ...DAV } });
  st.space = () => ({ webDavUrl: SPACE });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    await d.setValue(addressBox(d), 'https://other.example.com/dav');
    await d.click(button(d, 'Find my address'));
    await d.settle();
    assert.equal(spaces(d).length, 0, 'the saved password goes to no other address');
    assert.match(d.q('[role="alert"]').textContent, /Enter it again/);
    await d.setValue(addressBox(d), DAV.baseUrl);
    await d.click(button(d, 'Find my address'));
    await d.settle();
    assert.equal(spaces(d).length, 1);
    assert.equal(spaces(d)[0].body.useSavedSecret, true);
    assert.equal(spaces(d)[0].body.secret, '');
    assert.equal(addressBox(d).value, SPACE);
    assert.match(d.text(), /the saved password or key is not used\. Enter it again/, 'the found address is a new one, so Save will ask for the password');
  });
});

test('Storage: an answer that comes after the address or the kind changed is dropped', async () => {
  const { st, handler } = world({ storage: { ...DAV } });
  let answer;
  st.space = () => new Promise((resolve) => { answer = resolve; });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    await d.setValue(d.q('input[type="password"]'), 'made-up-77');
    await d.click(button(d, 'Find my address'));
    await d.settle();
    assert.ok(button(d, 'Looking…').disabled);
    for (const [box, other, back] of [[() => nameBox(d), 'mira', 'sam'], [() => d.q('input[type="password"]'), 'made-up-78', 'made-up-77']]) {
      await d.setValue(box(), other);
      await d.act(async () => { answer({ webDavUrl: SPACE }); });
      await d.settle();
      assert.equal(addressBox(d).value, DAV.baseUrl, `asked with another login than ${other}`);
      assert.doesNotMatch(d.text(), /Address filled in/);
      await d.setValue(box(), back);
      await d.click(button(d, 'Find my address'));
      await d.settle();
    }
    await d.setValue(addressBox(d), 'https://dav.example.com/typed');
    await d.act(async () => { answer({ webDavUrl: SPACE }); });
    await d.settle();
    assert.equal(addressBox(d).value, 'https://dav.example.com/typed');
    assert.doesNotMatch(d.text(), /Address filled in/);
    await d.click(button(d, 'Find my address'));
    await d.settle();
    const kinds = d.q('select');
    await d.act(async () => { kinds.value = 's3'; kinds.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    assert.equal(button(d, 'Find my address') || button(d, 'Looking…'), undefined, 'only for WebDAV');
    await d.act(async () => { answer({ webDavUrl: SPACE }); });
    await d.settle();
    assert.ok(!d.qa('input').some((i) => i.value === SPACE));
  });
});

test('Storage: what Find my address could not do is said in plain words, and an odd answer is never filled in', async () => {
  const { st, handler } = world({ storage: { ...DAV } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    await d.setValue(d.q('input[type="password"]'), 'made-up-77');
    for (const [reply, words] of [
      [() => json({ error: 'raw server words', code: 'storageSpaceNotOffered' }, 404), /does not say what your address is\. Keep the one you typed/],
      [() => json({ error: 'raw server words', code: 'storageLoginRejected' }, 400), /did not accept that username and password/],
      [() => json({ error: 'the storage server could not be reached' }, 502), /could not be reached\. Check that it is switched on/],
      [() => json({ error: 'the storage server did not answer in time' }, 504), /took too long to answer/],
      [() => json({ error: 'the storage server returned 503' }, 502), /a problem of its own/],
      [() => json({ error: "The storage server's list of spaces is larger than 64 KiB; keep the address as typed." }, 502), /Your address could not be found/],
      [() => json({ error: 'Enter a secret to test a different server or storage type.' }, 400), /Your address could not be found/],
      [() => ({}), /Your address could not be found/],
      [() => ({ webDavUrl: 'javascript:alert(1)' }), /Your address could not be found/],
    ]) {
      st.space = reply;
      await d.click(button(d, 'Find my address'));
      await d.settle();
      assert.match(d.q('[role="alert"]').textContent, words);
      assert.ok(!d.text().includes('raw server words'));
      assert.doesNotMatch(d.text(), /64 KiB|different server or storage type/);
      assert.equal(addressBox(d).value, DAV.baseUrl);
    }
    for (const type of [() => d.setValue(nameBox(d), 'mira'), () => d.setValue(d.q('input[type="password"]'), 'made-up-78')]) {
      st.space = () => json({ error: 'raw server words', code: 'storageLoginRejected' }, 400);
      await d.click(button(d, 'Find my address'));
      await d.settle();
      assert.match(d.q('[role="alert"]').textContent, /did not accept that username and password/);
      await type();
      assert.equal(d.q('[role="alert"]'), null, 'the refusal was about the login that was there before');
    }
  });
});
const folderRow = (d, name) => d.qa('[data-storage-folder] li button').find((b) => b.querySelector('span').textContent === name);

test('Storage: the Diary folder is picked from a list of folder names, one level at a time, and saved with no address or password asked', async () => {
  const { handler } = world({ storage: { ...DAV } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    assert.match(d.text(), /Diary folderNoevia\/Diary/);
    await d.click(button(d, 'Change folder'));
    await d.settle();
    assert.equal(d.qa('input').length, 0, 'nothing to type');
    assert.deepEqual(d.qa('[data-storage-folder] li button').map((b) => b.textContent), ['DiaryIn use now', 'Pages & more'], 'it opens beside the folder in use');
    assert.ok(!d.qa('button').some((b) => /^Use /.test(b.textContent)), 'the folder around it is not offered before anything was opened');
    await d.click(d.q('button[aria-label="Up one folder"]'));
    await d.settle();
    assert.deepEqual(d.qa('[data-storage-folder] li button').map((b) => b.textContent), ['Alpha', 'Noevia'], 'files are not shown');
    assert.equal(d.q('button[aria-label="Up one folder"]'), null, 'nothing above the top');
    assert.ok(!d.qa('[data-storage-folder] button').some((b) => /^Use /.test(b.textContent)), 'the whole storage is never offered');
    await d.click(folderRow(d, 'Alpha'));
    await d.settle();
    assert.match(d.text(), /There are no folders in here/);
    assert.equal(d.w.document.activeElement, d.q('[data-storage-open="Alpha"]'), 'the focus follows to the folder now open');
    await d.click(d.q('button[aria-label="Up one folder"]'));
    await d.settle();
    await d.click(folderRow(d, 'Noevia'));
    await d.settle();
    await d.click(folderRow(d, 'Pages & more'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.url === '/api/integrations/storage/files/Noevia/Pages%20%26%20more'));
    await d.click(button(d, 'Use “Pages & more”'));
    await d.settle();
    assert.equal(puts(d).length, 1);
    const { body } = puts(d)[0];
    assert.deepEqual([body.kind, body.baseUrl, body.username, body.corpusRoot, body.secret], ['webdav', DAV.baseUrl, 'sam', 'Noevia/Pages & more', undefined]);
    assert.match(d.text(), /Saved\. The Diary now uses Noevia\/Pages & more\./);
    assert.equal(d.q('[data-storage-folder]'), null);
    assert.equal(d.w.document.activeElement, button(d, 'Change folder'));
  });
});

test('Storage: a folder list or a folder save that fails says what went wrong and what to do, never the server\'s words', async () => {
  const { st, handler } = world({ storage: { ...DAV }, browseError: 'storage returned 404' });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change folder'));
    await d.settle();
    for (const [error, words] of [
      ['storage returned 401', /no longer accepts the saved sign-in\. Choose Change connection/],
      ['storage returned 403', /this account may not open that folder/],
      ['storage returned 404', /That folder is not there/],
      ['storage returned 429', /Wait a few minutes/],
      ['storage returned 503', /a problem of its own/],
      ['the storage server did not answer in time', /took too long to answer/],
      ['the storage server could not be reached', /could not be reached\. Check that it is switched on/],
      ['storage listing could not be read', /folders could not be loaded/],
    ]) {
      st.browseError = error;
      await d.click(button(d, 'Try again'));
      await d.settle();
      assert.match(d.q('[role="alert"]').textContent, words, error);
      assert.ok(!d.text().includes(error));
      assert.ok(!d.qa('button').some((b) => /^Use /.test(b.textContent)), 'a folder that could not be opened cannot be chosen');
    }
    st.browseError = null;
    await d.click(button(d, 'Try again'));
    await d.settle();
    await d.click(folderRow(d, 'Pages & more'));
    await d.settle();
    for (const [code, words] of [['storageLoginRejected', /no longer accepts the saved sign-in/], ['storageChanged', /changed somewhere else/], ['storageSecretRequired', /changed somewhere else/]]) {
      st.saveError = code;
      await d.click(button(d, 'Use “Pages & more”'));
      await d.settle();
      assert.match(d.q('[role="alert"]').textContent, words, code);
    }
    assert.match(d.text(), /Diary folderNoevia\/Diary/, 'the folder in use did not change');
  });
});

test('Storage: a typed folder the storage does not have is said before it is saved, and a second Save uses it all the same', async () => {
  const { st, handler } = world({ storage: { ...DAV } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change folder'));
    await d.settle();
    await d.click(button(d, 'Type the folder instead'));
    const box = () => d.q('[data-storage-folder] input');
    const type = async (folder) => { await d.setValue(box(), folder); await d.click(button(d, 'Save')); await d.settle(); };
    st.browseError = 'storage returned 404';
    await type('Noevia/Dairy');
    assert.equal(puts(d).length, 0, 'not saved yet');
    assert.match(d.q('[role="alert"]').textContent, /“Noevia\/Dairy” is not in your storage/);
    await d.setValue(box(), 'Noevia/Dairies');
    assert.equal(d.q('[role="alert"]'), null, 'said of the other name only');
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d).length, 0, 'another name is looked up again');
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d).length, 1);
    assert.equal(puts(d)[0].body.corpusRoot, 'Noevia/Dairies');
  });
  for (const error of [null, 'storage returned 503', 'the storage server could not be reached']) {
    const other = world({ storage: { ...DAV } });
    await withDom(server, { handler: other.handler }, async (d) => {
      await openStorage(d);
      await d.click(button(d, 'Change folder'));
      await d.settle();
      await d.click(button(d, 'Type the folder instead'));
      other.st.browseError = error;
      await d.setValue(d.q('[data-storage-folder] input'), 'Noevia/Pages');
      await d.click(button(d, 'Save'));
      await d.settle();
      assert.equal(puts(d).length, 1, `${error}: saved at once, the save itself says what is wrong`);
    });
  }
});

test('Storage: earlier Diary folders are listed as private and become ordinary only after a second question', async () => {
  const { handler, st } = world({ storage: { ...DAV, formerFolders: [{ id: '7', name: 'Old/Diary', all: false }, { id: '8', name: '', all: true }] } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    const box = () => d.q('[data-storage-former]');
    const asked = () => d.requests.filter((r) => r.url === '/api/integrations/storage/former-folder');
    assert.match(box().textContent, /Still private.*Old\/Diary.*The whole storage.*can read nothing in this storage/);
    assert.equal((box().textContent.match(/can read nothing/g) || []).length, 1, 'said only of the one that closes everything');
    await d.click(d.q('[aria-label="Make ordinary: Old/Diary"]'));
    await d.settle();
    assert.match(d.q('[role="alertdialog"]').textContent, /Make “Old\/Diary” ordinary.*cloud model and agents may then read/);
    await d.click(dialogButton(d, 'Cancel'));
    await d.settle();
    assert.equal(asked().length, 0);
    for (const [failed, said] of [[true, /still private/], [false, /“Old\/Diary” is ordinary now/]]) {
      st.formerError = failed;
      await d.click(d.q('[aria-label="Make ordinary: Old/Diary"]'));
      await d.settle();
      await d.click(dialogButton(d, 'Make ordinary'));
      await d.settle();
      assert.deepEqual(asked().at(-1).body, { id: '7' });
      assert.match(box().textContent, said);
      assert.ok(!d.text().includes('raw server words'));
    }
    assert.equal(d.q('[aria-label="Make ordinary: Old/Diary"]'), null);
    assert.ok(d.q('[aria-label="Make ordinary: The whole storage"]'));
  });
});

test('Storage: Change connection keeps the saved password while nothing else changed, and asks for it when something did', async () => {
  const { handler } = world({ storage: { ...DAV } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change connection'));
    await d.settle();
    assert.match(d.text(), /One is saved already/);
    await d.click(button(d, 'Test connection'));
    await d.settle();
    assert.equal(d.requests.find((r) => r.url.endsWith('/storage/test')).body.useSavedSecret, true);
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d).length, 1);
    assert.match(d.text(), /Saved\./);
    const elsewhere = () => d.q('[data-storage-elsewhere]')?.textContent ?? '';
    assert.equal(elsewhere(), '', 'the same connection leads nowhere else');
    const [address] = d.qa('input');
    await d.setValue(address, 'https://elsewhere.example.com/files');
    assert.match(elsewhere(), /moves nothing.*stay where they are now/, 'said before anything is saved');
    assert.doesNotMatch(d.text(), /One is saved already/);
    const before = d.requests.length;
    for (const name of ['Save', 'Test connection']) {
      await d.click(button(d, name));
      await d.settle();
      assert.match(d.q('[role="alert"]').textContent, /saved password or key is not used\. Enter it again/, name);
    }
    assert.equal(d.requests.length, before, 'nothing is sent to the new address without a password');
    await d.setValue(d.q('input[type="password"]'), 'typed-again-1');
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d).length, 2);
    assert.equal(puts(d)[1].body.secret, 'typed-again-1');
    const pick = (kind) => d.act(async () => { const s = d.q('select'); Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(s, kind); s.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    for (const kind of ['s3', 'nextcloud', 'local']) { await pick(kind); assert.match(elsewhere(), /moves nothing/, kind); assert.equal(/forgets the sign-in/.test(elsewhere()), kind === 'local', kind); assert.equal(/every copy from a linked folder/.test(d.q('[data-storage-everywhere]')?.textContent ?? ''), kind === 's3', `${kind}: linked copies go`); }
  });
});

test('Storage: setting one up for the first time asks for everything in one form, folder included; S3 types its folder', async () => {
  const { st, handler } = world({ storage: { kind: 'local', baseUrl: '', username: '', corpusRoot: '' } });
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    assert.equal(button(d, 'Change folder'), undefined);
    await d.click(button(d, 'Change storage'));
    await d.settle();
    await d.act(async () => { const s = d.q('select'); Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(s, 'webdav'); s.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    assert.equal(d.qa('input').length, 4, 'address, folder, username, password');
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /Fill in the address/);
    assert.equal(puts(d).length, 0);
  });
  st.storage = { ...DAV, kind: 's3', bucket: 'notes', region: 'us-east-1', corpusRoot: 'diary' };
  await withDom(server, { handler }, async (d) => {
    await openStorage(d);
    await d.click(button(d, 'Change folder'));
    await d.settle();
    await d.setValue(d.q('[data-storage-folder] input'), '/diary/new/');
    await d.click(button(d, 'Save'));
    await d.settle();
    assert.equal(puts(d)[0].body.corpusRoot, 'diary/new');
    await d.click(button(d, 'Change folder'));
    await d.settle();
    await d.setValue(d.q('[data-storage-folder] input'), ' / ');
    assert.equal(button(d, 'Save').disabled, true, 'the top of a bucket is no Diary folder either');
    assert.ok(!d.requests.some((r) => r.url.includes('/storage/files')), 'a bucket is listed from the saved folder down, so it is not offered as a list');
  });
});

test('the keep-the-password rule and the failure sentences, field by field', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/connections-model.ts');
  const s3 = { ...DAV, kind: 's3', bucket: 'notes', region: 'us-east-1' };
  assert.equal(m.keepsSavedSecret({ ...DAV, baseUrl: `${DAV.baseUrl}/`, corpusRoot: 'X' }, DAV), true);
  assert.equal(m.keepsSavedSecret({ ...s3, region: '' }, s3), true, 'an empty region is the default one');
  for (const change of [{ kind: 'nextcloud' }, { baseUrl: 'https://dav.example.com' }, { username: 'Sam' }]) assert.equal(m.keepsSavedSecret({ ...DAV, ...change }, DAV), false, JSON.stringify(change));
  for (const change of [{ bucket: 'other' }, { region: 'eu-west-1' }]) assert.equal(m.keepsSavedSecret({ ...s3, ...change }, s3), false, JSON.stringify(change));
  assert.equal(m.keepsSavedSecret(DAV, { ...DAV, secretConfigured: false }), false);
  assert.match(m.storageProblem(Object.assign(new Error('raw'), { code: 'storageFolderRefused' }), 'save'), /folder name can’t be used/);
  assert.match(m.storageProblem(new Error('WebDAV returned 401'), 'test'), /did not accept that username and password/);
  assert.match(m.storageProblem(new Error('WebDAV returned 404'), 'test'), /address or the folder is not there/);
  assert.match(m.storageProblem(new Error('S3 returned 403 — check the access key and secret'), 'test'), /did not accept/);
  assert.match(m.storageProblem(new Error('S3 returned 404 — no such bucket'), 'test'), /no bucket with that name/);
  assert.match(m.storageProblem(new Error('fetch failed'), 'test'), /could not be reached/);
  assert.match(m.storageProblem(new Error('The operation was aborted due to timeout'), 'test'), /too long to answer/);
  assert.match(m.storageProblem(Object.assign(new Error('diary_tainted_external_refused'), { code: 'diary_tainted_external_refused' }), 'browse'), /Diary read lock is on.*App access keys/);
  const nc = { ...DAV, kind: 'nextcloud', baseUrl: 'https://cloud.example.com/remote.php/dav/files/Mira' };
  assert.equal(m.leadsElsewhere(nc, nc, 'https://cloud.example.com/'), false, 'signing in to the same Nextcloud again');
  assert.equal(m.leadsElsewhere(nc, nc, 'https://other.example.com'), true);
  assert.equal(m.leadsElsewhere({ ...DAV, corpusRoot: 'X' }, DAV), false, 'another folder has its own sentence');
  for (const change of [{ username: 'Sam' }, { baseUrl: 'https://dav.example.com' }, { kind: 'local' }]) assert.equal(m.leadsElsewhere({ ...DAV, ...change }, DAV), true, JSON.stringify(change));
  assert.equal(m.leadsElsewhere({ ...s3, bucket: 'other' }, s3), true);
  // Saving takes the copies out of the projects exactly where the server can't tell the Diary apart (server-projects `Diary::of`).
  for (const next of [s3, { ...s3, corpusRoot: '' }, { ...DAV, corpusRoot: '' }, { ...DAV, corpusRoot: ' / ' }]) {
    assert.equal(m.losesDiaryFolder(next, DAV), true, JSON.stringify(next));
    assert.equal(m.losesDiaryFolder(next, null), true);
    assert.equal(m.losesDiaryFolder(next, s3), false, 'they went before');
  }
  for (const next of [DAV, nc, { ...nc, corpusRoot: '' }, { ...DAV, kind: 'local', corpusRoot: '' }]) assert.equal(m.losesDiaryFolder(next, DAV), false, JSON.stringify(next));
  assert.equal(m.parentFolder('a/b/c'), 'a/b');
  assert.equal(m.parentFolder('a'), '');
});

test('Storage: with the Diary off the editor is not offered (as in classic); a member sees no server address before opening it', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await fresh(d);
    const { StorageSection } = await d.ssr('/src/v2/shell/StorageSection.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    await d.mount(d.React.createElement(SessionContext.Provider, { value: { user: { id: 'u', username: 's', displayName: 'S', role: 'member', diaryEnabled: false }, signOut: async () => {} } }, d.React.createElement(StorageSection)));
    await d.settle();
    assert.match(d.text(), /Turn the Diary on under Account/);
    for (const name of ['Change storage', 'Change connection', 'Change folder']) assert.equal(button(d, name), undefined);
    assert.ok(!d.text().includes('cloud.example.com'));
    assert.equal(adminCalls(d).length, 0);
  });
});

// ── 4. AI services ───────────────────────────────────────────────────────────────────────────

async function openProviders(d) { await fresh(d); const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx'); await d.mount(d.React.createElement(ProvidersSection)); await d.settle(); }
const field = (d, label) => [...d.qa('label')].find((l) => l.textContent.startsWith(label))?.querySelector('input,select');

test('AI services: adding one saves it, then tests it by its own id; a refused test takes the row out again and reads as a fixed sentence', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await openProviders(d);
    assert.match(d.text(), /My OpenAI/);
    assert.ok(!d.text().includes('chatgpt.invalid'), 'the ChatGPT row is its own card, not a service row');
    await d.click(button(d, 'Add an AI service'));
    await d.setValue(field(d, 'Name'), 'Home Ollama');
    await d.setValue(field(d, 'Web address of the service'), 'http://host.docker.internal:11434/v1');
    await d.setValue(field(d, 'Key'), 'sk-secret-key-123');
    st.testError = true;
    await d.click(button(d, 'Connect this service'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /could not connect to that service/);
    assert.ok(!d.text().includes('/api/providers'), 'no route name');
    assert.equal(d.requests.filter((r) => r.url === '/api/providers' && r.method === 'POST').length, 1, 'kept first, so its own address can be tested');
    assert.equal(d.requests.filter((r) => r.method === 'DELETE').length, 1, 'the row saved for the test is taken out again');
    assert.ok(!st.providers.some((p) => p.label === 'Home Ollama'), 'nothing is left behind');
    st.testError = null;
    await d.click(button(d, 'Connect this service'));
    await d.settle();
    const order = d.requests.filter((r) => r.url.startsWith('/api/providers') && r.method === 'POST').map((r) => r.url);
    assert.deepEqual(order.slice(-2), ['/api/providers', '/api/providers/test']);
    assert.ok(d.requests.filter((r) => r.url === '/api/providers/test').every((r) => /^p-new\d+$/.test(r.body.providerId)), 'tested by the new row\u2019s id');
    const created = d.requests.find((r) => r.url === '/api/providers' && r.method === 'POST');
    assert.equal(created.body.apiKey, 'sk-secret-key-123');
    assert.equal(created.body.shared, true === false);
    assert.match(d.text(), /Home Ollama is connected/);
    assert.ok(!stored(d).includes('sk-secret-key-123'), 'the key is never kept in browser storage');
    assert.ok(!d.text().includes('sk-secret-key-123'), 'and never shown again');
  });
});

test('AI services: only an administrator can share one; a member cannot change a shared row or see addresses; Remove asks first', async () => {
  for (const [role, admin] of [['admin', true], ['member', false]]) {
    const { st, handler } = world();
    await withDom(server, { role, handler }, async (d) => {
      await openProviders(d);
      assert.equal(/http:\/\/house:9/.test(d.text()), admin, `${role}: addresses`);
      assert.equal(!!d.q('button[aria-label="Change House service"]'), admin, `${role}: shared row is editable by an administrator only`);
      assert.ok(d.q('button[aria-label="Change My OpenAI"]'), 'own rows can always be changed');
      assert.equal(!!d.q('button[aria-label="Change Local engine"]'), false, 'the default service cannot be changed');
      await d.click(button(d, 'Add an AI service'));
      assert.equal(!!d.byText('label', 'Share with everyone'), admin, `${role}: share box`);
      assert.equal(adminCalls(d).length, 0);
      await d.click(button(d, 'Cancel'));
      const before = d.requests.length;
      await d.click(d.q('button[aria-label="Remove My OpenAI"]'));
      assert.match(d.q('[role="alertdialog"]').textContent, /forget this service and its saved key/);
      assert.equal(d.requests.slice(before).filter((r) => r.method === 'DELETE').length, 0, 'nothing is deleted before the confirm');
      await d.click(dialogButton(d, 'Keep it'));
      assert.equal(st.providers.some((p) => p.id === 'p1'), true);
      await d.click(d.q('button[aria-label="Remove My OpenAI"]'));
      await d.click(dialogButton(d, 'Remove'));
      await d.settle();
      assert.equal(st.providers.some((p) => p.id === 'p1'), false);
      assert.match(d.text(), /My OpenAI was removed/);
    });
  }
});

test('AI services: moving a service to another server needs the key again, and the form says so before sending', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await openProviders(d);
    await d.click(d.q('button[aria-label="Change My OpenAI"]'));
    await d.setValue(field(d, 'Web address of the service'), 'https://elsewhere.example.com/v1');
    await d.click(button(d, 'Save changes'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /different server/);
    assert.equal(d.requests.filter((r) => r.method === 'PUT').length, 0);
    await d.setValue(field(d, 'Key'), 'sk-new');
    await d.click(button(d, 'Save changes'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.url === '/api/providers/test' && r.body.providerId === 'p1'));
    assert.equal(st.providers.find((p) => p.id === 'p1').baseUrl, 'https://elsewhere.example.com/v1');
  });
});

// ── 5. ChatGPT ───────────────────────────────────────────────────────────────────────────────

async function openChatGpt(d) { await fresh(d); const { ChatGptSection } = await d.ssr('/src/v2/shell/ChatGptSection.tsx'); await d.mount(d.React.createElement(ChatGptSection)); await d.settle(); }
const gptCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/providers/chatgpt'));

test('ChatGPT: nothing is shown or asked while the server switch is off, or for a member', async () => {
  for (const [role, flags] of [['admin', { chatgptOAuth: false }], ['admin', {}], ['member', { chatgptOAuth: true }]]) {
    const { handler } = world({ flags });
    await withDom(server, { role, handler }, async (d) => {
      await openChatGpt(d);
      assert.ok(!/ChatGPT/.test(d.text()), `${role} ${JSON.stringify(flags)}`);
      assert.equal(gptCalls(d).length, 0, `${role} ${JSON.stringify(flags)}: zero ChatGPT requests`);
    });
  }
});

test('ChatGPT: sign-in shows the code and address, asks until approved, connects, and Disconnect asks first', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await openChatGpt(d);
    assert.match(d.text(), /Not connected/);
    assert.match(d.text(), /go to OpenAI, outside this server/);
    await d.click(button(d, 'Sign in with ChatGPT'));
    await d.settle(10);
    assert.match(d.text(), /ABCD-EFGH/);
    assert.match(d.q('a[href="https://auth.openai.com/codex/device"]').textContent, /OpenAI/);
    assert.ok(!stored(d).includes('ABCD-EFGH'), 'the code is never written to browser storage');
    await d.settle(2300);
    assert.match(d.text(), /Connected/);
    assert.match(d.text(), /sam@example.com · Plus/);
    assert.match(d.text(), /gpt-a, gpt-b/);
    assert.ok(!d.text().includes('ABCD-EFGH'));
    const before = d.requests.length;
    await d.click(button(d, 'Disconnect'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Chats that use it will stop working/);
    assert.equal(d.requests.slice(before).filter((r) => r.method === 'DELETE').length, 0);
    await d.click(dialogButton(d, 'Disconnect'));
    await d.settle();
    assert.equal(st.gpt.state, 'disconnected');
  });
});

test('ChatGPT: a failed start reads as a fixed sentence; Cancel ends the login on the server', async () => {
  const { st, handler } = world({ gptStartError: true });
  await withDom(server, { handler }, async (d) => {
    await openChatGpt(d);
    await d.click(button(d, 'Sign in with ChatGPT'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /ChatGPT sign-in could not start/);
    assert.ok(!d.text().includes('/api/'));
    st.gptStartError = false;
    await d.click(button(d, 'Sign in with ChatGPT'));
    await d.settle(10);
    await d.click(button(d, 'Cancel'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.url.endsWith('/device/cancel')).body, { loginId: 'login-1' });
  });
});

// ── 6. The whole page ────────────────────────────────────────────────────────────────────────

test('Integrations as a whole page: a member sends zero /api/admin/*, sees no ChatGPT card, and every piece sits on the page', async () => {
  const { handler } = world();
  for (const role of ['admin', 'member']) {
    await withDom(server, { role, handler }, async (d) => {
      await fresh(d);
      const { StorageSection } = await d.ssr('/src/v2/shell/StorageSection.tsx');
      const { ConnectorsSection } = await d.ssr('/src/v2/shell/ConnectorsSection.tsx');
      await d.mount(d.React.createElement(d.React.Fragment, null, d.React.createElement(StorageSection), d.React.createElement(ConnectorsSection)));
      await d.settle(150);
      for (const re of [/Storage/, /Google Drive/]) assert.match(d.text(), re);
      // Storage and Google Drive connectors live cleanly here with no duplicate ChatGPT card.
      assert.doesNotMatch(d.text(), /ChatGPT subscription/);
      assert.equal(adminCalls(d).length, 0);
      assert.equal(d.qa('a').filter((a) => /^\/(settings|customise)/.test(a.getAttribute('href') || '')).length, 0, 'no link out to the classic pages');
    });
  }
});
