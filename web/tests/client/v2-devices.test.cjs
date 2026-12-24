'use strict';
// B11 app passwords and "Connect a device", B10 signed-in native apps (docs/qa/v2-parity-matrix-2026-11-29.md): Settings > Devices, for every
// account. jsdom through Vite SSR with a fetch stub that records every request (not a real browser: no layout, no real clipboard).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const SECRET = 'qa-app-secret-9f3k2m-xyz';
const SHARING_OFF = { available: true, scope: 'off', endpointScope: 'lan', cleartext: true, url: 'http://noevia.local:8022/dav/sam', eligible: true };

function world(over = {}) {
  const st = {
    sharing: { ...SHARING_OFF }, passwords: [], native: false, devices: [], failList: false, failCreate: false, failRevoke: false, failSharing: false, failFeatures: false, failDevices: false, failDeviceRevoke: false, createError: 'boom', seq: 0, ...over,
  };
  const handler = (rel, method, body) => {
    let m;
    if (rel === '/api/profile/sharing' && method === 'GET') return st.failSharing ? json({ error: 'HTTP 500 /api/profile/sharing' }, 500) : st.sharing;
    if (rel === '/api/profile/sharing' && method === 'PUT') { st.sharing = { ...st.sharing, scope: body.scope }; return st.sharing; }
    if (rel === '/api/profile/app-passwords' && method === 'GET') return st.failList ? json({ error: 'HTTP 500 /api/profile/app-passwords' }, 500) : { appPasswords: st.passwords };
    if (rel === '/api/profile/app-passwords' && method === 'POST') {
      if (st.failCreate) return json({ error: st.createError }, 500);
      const made = { id: `ap${++st.seq}`, name: body.name, scope: body.scope, createdAt: Date.now(), lastUsedAt: null };
      st.passwords = [...st.passwords, made];
      return { id: made.id, password: SECRET };
    }
    if ((m = /^\/api\/profile\/app-passwords\/([^/]+)$/.exec(rel)) && method === 'DELETE') { if (st.failRevoke) return json({ error: 'HTTP 500' }, 500); st.passwords = st.passwords.filter((p) => p.id !== m[1]); return { ok: true }; }
    if (rel === '/api/profile' && method === 'GET') return { user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true }, passkeys: [], sessions: [] };
    // Files are shared only from a Diary on this server, so that is where this one is; the look-up that fails has its tests in v2-diary-share.test.cjs.
    if (rel === '/api/integrations/storage' && method === 'GET') return { kind: 'local', baseUrl: '', username: '', corpusRoot: '' };
    if (rel === '/api/features') return st.failFeatures ? json({}, 500) : { flags: { nativeClientAuth: st.native } };
    if (rel === '/api/auth/devices' && method === 'GET') return st.failDevices ? json({ error: 'HTTP 500' }, 500) : { devices: st.devices };
    if ((m = /^\/api\/auth\/devices\/([^/]+)$/.exec(rel)) && method === 'DELETE') { if (st.failDeviceRevoke) return json({ error: 'HTTP 500' }, 500); st.devices = st.devices.filter((x) => x.id !== m[1]); return { ok: true }; }
    return undefined;
  };
  return { st, handler };
}

async function open(d) {
  // The features read is cached for a short while across renders; every test starts with an empty cache.
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DevicesPane } = await d.ssr('/src/v2/shell/DevicesPane.tsx');
  await d.mount(d.React.createElement(DevicesPane));
  await d.settle();
}
const copiedValues = (d) => { const out = []; Object.defineProperty(d.w.navigator, 'clipboard', { value: { writeText: async (v) => { out.push(v); } }, configurable: true }); return out; };
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const dialogButton = (d, text) => d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === text);
const stored = (d) => { const out = []; for (const store of [d.w.localStorage, d.w.sessionStorage]) for (let i = 0; i < store.length; i++) out.push(store.key(i), store.getItem(store.key(i))); return out.join('\n'); };
const adminCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/admin/'));
const deviceCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/auth/devices'));

// ── 1. Pure rules ────────────────────────────────────────────────────────────────────────────

test('what "Connect a device" can do depends on what the server shares and where the Diary lives', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/devices-model.ts');
  assert.equal(m.connectState(null), 'loading');
  assert.equal(m.connectState({ ...SHARING_OFF, available: false }), 'not-offered');
  assert.equal(m.connectState({ ...SHARING_OFF, eligible: false }), 'not-eligible');
  assert.equal(m.connectState({ ...SHARING_OFF, endpointScope: undefined }), 'not-eligible');
  assert.equal(m.connectState(SHARING_OFF), 'ready');
  assert.equal(m.willTurnOnSharing(SHARING_OFF), true);
  assert.equal(m.willTurnOnSharing({ ...SHARING_OFF, scope: 'lan' }), false);
  assert.equal(m.needsCleartextOk(SHARING_OFF), true, 'plain http asks first');
  assert.equal(m.needsCleartextOk({ ...SHARING_OFF, cleartext: false }), false);
  assert.equal(m.needsCleartextOk({ ...SHARING_OFF, scope: 'lan' }), false, 'already on: nothing to switch on');
});

test('a server refusal is shown only when it reads as a sentence for a person', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/devices-model.ts');
  assert.equal(m.sentence(new Error('You already have an app password with that name.'), m.CREATE_FAILED), 'You already have an app password with that name.');
  for (const raw of ['HTTP 500', '/api/profile/app-passwords failed', 'boom', 'app password (500)']) assert.equal(m.sentence(new Error(raw), m.CREATE_FAILED), m.CREATE_FAILED, raw);
});

// ── 2. Who sees what ─────────────────────────────────────────────────────────────────────────

test('a member opens Settings > Devices and it asks for no administrator page', async () => {
  const { handler } = world();
  await withDom(server, { hash: '#/settings/devices', role: 'member', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const Host = () => { const themeState = useTheme(); const layoutState = useLayout(); return d.React.createElement(SettingsPage, { themeState, layoutState, onResetUi() {} }); };
    await d.mount(d.React.createElement(Host));
    await d.settle();
    assert.equal(d.q('[data-settings-page-btn="devices"]')?.getAttribute('aria-current'), 'page', 'Devices is the open page');
    assert.ok(d.q('[data-settings-section="devices"]'), 'Devices section rendered');
    assert.match(d.text(), /Connect a device/);
    assert.match(d.text(), /App passwords/);
    assert.deepEqual(adminCalls(d), []);
  });
});

// ── 3. App passwords ─────────────────────────────────────────────────────────────────────────

test('app passwords explain themselves and list what exists, with where it works and when it was last used', async () => {
  const { handler } = world({ passwords: [
    { id: 'ap1', name: 'Obsidian on my laptop', scope: 'lan', createdAt: Date.UTC(2026, 10, 3), lastUsedAt: null },
    { id: 'ap2', name: 'Phone', scope: 'public', createdAt: Date.UTC(2026, 10, 1), lastUsedAt: Date.UTC(2026, 10, 20) },
  ] });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    const t = d.text();
    assert.match(t, /cannot sign in to Noevia itself/);
    assert.match(t, /Obsidian on my laptop/);
    assert.match(t, /Works on your own network/);
    assert.match(t, /never used yet/);
    assert.match(t, /Works over the internet \(https\)/);
    assert.match(t, /last used/);
    assert.doesNotMatch(t, /\bLAN scope\b|Credential scope/);
  });
});

test('making an app password shows it once, can be copied, and is gone when dismissed; the browser never stores it', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    const copied = copiedValues(d);
    await open(d);
    assert.match(d.text(), /You have no app passwords yet/);
    const name = d.q('input[placeholder^="For example: Obsidian"]');
    await d.setValue(name, 'Obsidian on my laptop');
    await d.click(d.byText('[role="radio"]', 'Over the internet'));
    await d.click(button(d, 'Make app password'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.url === '/api/profile/app-passwords' && r.method === 'POST').body, { name: 'Obsidian on my laptop', scope: 'public' });
    const box = d.q('textarea[aria-label="App password for Obsidian on my laptop"]');
    assert.equal(box.value, SECRET);
    assert.match(d.text(), /shown only here and only now/);
    assert.match(d.text(), /Obsidian on my laptop/, 'the new password is in the list');
    await d.click(d.q('button[aria-label="Copy App password for Obsidian on my laptop"]'));
    assert.deepEqual(copied, [SECRET]);
    assert.match(d.text(), /Copied/);
    assert.doesNotMatch(stored(d), new RegExp(SECRET), 'a password is never written to browser storage');
    // The list read the server gave back never carried the password.
    assert.equal(st.passwords.length, 1);
    await d.click(button(d, 'I have saved it'));
    assert.equal(d.q('textarea[aria-label^="App password for"]'), null);
    assert.doesNotMatch(d.text(), new RegExp(SECRET));
  });
});

test('while a new password is on screen another cannot be made; dismissing frees the form', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.setValue(d.q('input[placeholder^="For example: Obsidian"]'), 'One');
    await d.click(button(d, 'Make app password'));
    await d.settle();
    assert.equal(button(d, 'Make app password').disabled, true);
    assert.equal(d.q('input[placeholder^="For example: Obsidian"]').disabled, true);
    assert.match(d.text(), /Save or dismiss the password above to make another/);
    await d.click(button(d, 'I have saved it'));
    assert.equal(d.q('input[placeholder^="For example: Obsidian"]').disabled, false);
  });
});

test('revoking asks first with the consequence in words; nothing is sent until confirmed; the list is read again', async () => {
  const { st, handler } = world({ passwords: [{ id: 'ap1', name: 'Phone', scope: 'lan', createdAt: Date.now(), lastUsedAt: null }] });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('button[aria-label="Revoke Phone"]'));
    assert.match(d.text(), /Revoke “Phone”\?/);
    assert.match(d.text(), /loses access to your Diary files straight away/);
    assert.match(d.text(), /cannot be undone/);
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false, 'nothing sent before the confirm');
    await d.click(dialogButton(d, 'Cancel'));
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false);
    await d.click(d.q('button[aria-label="Revoke Phone"]'));
    await d.click(dialogButton(d, 'Revoke'));
    await d.settle();
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/profile/app-passwords/ap1']);
    assert.equal(st.passwords.length, 0);
    assert.match(d.text(), /was revoked/);
    assert.match(d.text(), /You have no app passwords yet/);
  });
});

test('revoking a password that is still on screen clears it from the screen too', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.setValue(d.q('input[placeholder^="For example: Obsidian"]'), 'Laptop');
    await d.click(button(d, 'Make app password'));
    await d.settle();
    assert.ok(d.q('textarea[aria-label="App password for Laptop"]'));
    await d.click(d.q('button[aria-label="Revoke Laptop"]'));
    await d.click(dialogButton(d, 'Revoke'));
    await d.settle();
    assert.equal(d.q('textarea[aria-label^="App password for"]'), null);
  });
});

test('a failed read says so in a fixed sentence (no route, no status) and Try again works', async () => {
  const { st, handler } = world({ failList: true });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.match(d.text(), /Your app passwords could not be loaded\. Try again\./);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500/);
    st.failList = false;
    await d.click(button(d, 'Try again'));
    await d.settle();
    assert.match(d.text(), /You have no app passwords yet/);
  });
});

test('a failed write shows a server sentence when it reads as one and a fixed line when it does not', async () => {
  const { st, handler } = world({ failCreate: true, createError: 'You already have an app password with that name.' });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.setValue(d.q('input[placeholder^="For example: Obsidian"]'), 'Phone');
    await d.click(button(d, 'Make app password'));
    await d.settle();
    assert.match(d.text(), /You already have an app password with that name\./);
    st.createError = 'POST /api/profile/app-passwords failed: 500';
    await d.click(button(d, 'Make app password'));
    await d.settle();
    assert.match(d.text(), /The app password could not be made\. Try again\./);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
    assert.equal(d.q('textarea[aria-label^="App password for"]'), null, 'no password is shown for a failed call');
  });
  const w2 = world({ passwords: [{ id: 'ap1', name: 'Phone', scope: 'lan', createdAt: Date.now(), lastUsedAt: null }], failRevoke: true });
  await withDom(server, { handler: w2.handler }, async (d) => {
    await open(d);
    await d.click(d.q('button[aria-label="Revoke Phone"]'));
    await d.click(dialogButton(d, 'Revoke'));
    await d.settle();
    assert.match(d.text(), /could not be revoked/);
    assert.ok(d.q('button[aria-label="Revoke Phone"]'), 'still listed after a failed revoke');
  });
});

// ── 4. Connect a device ──────────────────────────────────────────────────────────────────────

test('Connect a device turns sharing on, makes the password and shows address, username and password once with copy buttons', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    const copied = copiedValues(d);
    await open(d);
    assert.match(d.text(), /File sharing is off for your account\. Connecting turns it on/);
    const connect = () => button(d, 'Connect device');
    await d.setValue(d.q('input[placeholder="For example: Laptop"]'), 'Laptop');
    assert.equal(connect().disabled, true, 'plain http needs the acknowledgement first');
    await d.click(d.q('button[aria-label="I understand the password is not encrypted"]'));
    assert.equal(connect().disabled, false);
    await d.click(connect());
    await d.settle();
    const calls = d.requests.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.url} ${JSON.stringify(r.body)}`);
    assert.deepEqual(calls, ['PUT /api/profile/sharing {"scope":"lan","acknowledgeCleartext":true}', 'POST /api/profile/app-passwords {"name":"Laptop","scope":"lan"}']);
    assert.equal(st.sharing.scope, 'lan');
    assert.equal(d.q('textarea[aria-label="Address"]').value, 'http://noevia.local:8022/dav/sam');
    assert.equal(d.q('textarea[aria-label="Username"]').value, 'sam');
    assert.equal(d.q('textarea[aria-label="App password"]').value, SECRET);
    assert.match(d.text(), /shown only now/);
    assert.match(d.text(), /Finder choose Go, then Connect to Server/);
    await d.click(d.q('button[aria-label="Copy App password"]'));
    assert.deepEqual(copied, [SECRET]);
    assert.doesNotMatch(stored(d), new RegExp(SECRET));
    await d.click(button(d, 'Done, I have copied it'));
    assert.equal(d.q('textarea[aria-label="App password"]'), null);
    assert.doesNotMatch(d.text(), new RegExp(SECRET));
    assert.match(d.text(), /Laptop/, 'the new password is in the list below');
  });
});

test('when sharing is already on, Connect a device only makes the password', async () => {
  const { handler } = world({ sharing: { ...SHARING_OFF, scope: 'lan' } });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.doesNotMatch(d.text(), /Connecting turns it on/);
    assert.equal(d.q('button[aria-label="I understand the password is not encrypted"]'), null);
    await d.setValue(d.q('input[placeholder="For example: Laptop"]'), 'Tablet');
    await d.click(button(d, 'Connect device'));
    await d.settle();
    assert.equal(d.requests.some((r) => r.method === 'PUT'), false);
    assert.equal(d.requests.filter((r) => r.method === 'POST').length, 1);
    assert.ok(d.q('textarea[aria-label="App password"]'));
  });
});

test('when the server shares no files, or the Diary is not kept on it, Connect a device says so and offers nothing to send', async () => {
  for (const [over, re] of [[{ sharing: { ...SHARING_OFF, available: false } }, /not set up to share files/], [{ sharing: { ...SHARING_OFF, eligible: false } }, /kept on this server/]]) {
    const { handler } = world(over);
    await withDom(server, { handler }, async (d) => {
      await open(d);
      assert.match(d.text(), re);
      assert.equal(button(d, 'Connect device'), undefined);
      assert.equal(d.requests.some((r) => r.method === 'PUT'), false);
    });
  }
});

test('a failed Connect keeps the form, words the failure plainly and shows no password', async () => {
  const { handler } = world({ failCreate: true, sharing: { ...SHARING_OFF, scope: 'lan' } });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.setValue(d.q('input[placeholder="For example: Laptop"]'), 'Laptop');
    await d.click(button(d, 'Connect device'));
    await d.settle();
    assert.match(d.text(), /The device could not be connected\. Check the name and try again\./);
    assert.equal(d.q('textarea[aria-label="App password"]'), null);
    assert.ok(button(d, 'Connect device'));
  });
  const w2 = world({ failSharing: true });
  await withDom(server, { handler: w2.handler }, async (d) => {
    await open(d);
    assert.match(d.text(), /Device access could not be checked right now/);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
  });
});

// ── 5. Signed-in native apps (B10) ───────────────────────────────────────────────────────────

test('with native apps off there is no Signed-in apps section and no request for the list', async () => {
  const { handler } = world({ native: false, devices: [{ id: 'd1', clientName: 'Noevia for Mac', createdAt: 1, lastUsedAt: 2, expiresAt: 3, ip: null, userAgent: '' }] });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.doesNotMatch(d.text(), /Signed-in apps/);
    assert.deepEqual(deviceCalls(d), []);
  });
  // The flag itself cannot be read: treated as off, still nothing asked.
  const w2 = world({ failFeatures: true });
  await withDom(server, { handler: w2.handler }, async (d) => {
    await open(d);
    assert.doesNotMatch(d.text(), /Signed-in apps/);
    assert.deepEqual(deviceCalls(d), []);
  });
});

test('with native apps on, the list shows each app; signing one out asks first and names what happens', async () => {
  const { st, handler } = world({ native: true, devices: [
    { id: 'd1', clientName: 'Noevia for Mac', createdAt: Date.UTC(2026, 10, 1), lastUsedAt: Date.UTC(2026, 10, 25), expiresAt: Date.UTC(2027, 1, 1), ip: '10.0.0.5', userAgent: 'x' },
    { id: 'd2', clientName: 'Noevia for iPhone', createdAt: Date.UTC(2026, 10, 2), lastUsedAt: Date.UTC(2026, 10, 26), expiresAt: Date.UTC(2027, 1, 1), ip: null, userAgent: 'y' },
  ] });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await open(d);
    assert.match(d.text(), /Signed-in apps/);
    assert.match(d.text(), /Noevia for Mac/);
    assert.match(d.text(), /10\.0\.0\.5/);
    await d.click(d.q('button[aria-label="Sign out Noevia for Mac"]'));
    assert.match(d.text(), /Sign out “Noevia for Mac”\?/);
    assert.match(d.text(), /needs a new approval code/);
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false, 'nothing sent before the confirm');
    await d.click(dialogButton(d, 'Sign out'));
    await d.settle();
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/auth/devices/d1']);
    assert.deepEqual(st.devices.map((x) => x.id), ['d2']);
    assert.match(d.text(), /“Noevia for Mac” was signed out/);
    assert.doesNotMatch(d.text(), /10\.0\.0\.5/);
    assert.deepEqual(adminCalls(d), [], 'a member asks for no administrator page');
  });
});

test('native apps: a failed read and a failed sign-out are worded plainly', async () => {
  const { st, handler } = world({ native: true, failDevices: true });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.match(d.text(), /The signed-in apps could not be loaded\. Try again\./);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500/);
    st.failDevices = false;
    st.devices = [{ id: 'd1', clientName: 'Noevia for Mac', createdAt: 1, lastUsedAt: 2, expiresAt: 3, ip: null, userAgent: '' }];
    st.failDeviceRevoke = true;
    await d.click(button(d, 'Try again'));
    await d.settle();
    await d.click(d.q('button[aria-label="Sign out Noevia for Mac"]'));
    await d.click(dialogButton(d, 'Sign out'));
    await d.settle();
    assert.match(d.text(), /That app could not be signed out\. Try again\./);
    assert.ok(d.q('button[aria-label="Sign out Noevia for Mac"]'));
  });
});

// ── 6. Wiring ────────────────────────────────────────────────────────────────────────────────

test('v2 uses classic’s own routes, keeps no password in storage and never logs one', () => {
  const read = (p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', p), 'utf8');
  const api = read('data/devices-api.ts');
  for (const route of ['/api/profile/app-passwords', '/api/profile/sharing', '/api/profile', 'device-api']) assert.ok(api.includes(route), route);
  assert.match(api, /fetchFeatureFlags/);
  const pane = read('shell/DevicesPane.tsx');
  assert.doesNotMatch(api + pane, /localStorage|sessionStorage|console\./);
  const pages = read('lib/settings-search.ts');
  assert.match(pages, /'Account', 'Devices'/);
  assert.doesNotMatch(pages.match(/export const SETTINGS_ADMIN_ONLY[^\n]*/)[0], /Devices/, 'every account gets Devices');
});
