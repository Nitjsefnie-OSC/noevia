'use strict';
// Parity rows E7 and E4 (docs/qa/v2-parity-matrix-2026-11-29.md): the Diary's Sharing tab (file sharing on AND OFF, the address, the
// connectors with a credential shown once, revoke with a confirm, links to and from Settings > Devices) and its Extras tab (the
// Diary assistant's extra attachments: set up, list, add, remove, tool sets). jsdom through Vite SSR with a fetch stub (not a real
// browser: no real clipboard, layout or file chooser). Synthetic text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { world: anyWorld } = require('./v2-diary-world.cjs');
// The server shares files only from a Diary on its own disk, so that is where these tests keep it; a Diary in the person's own storage has its tests at the end.
const world = (over = {}) => anyWorld({ storageKind: 'local', ...over });

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LEAK = /\/api\/|HTTP \d|\bboom\b|\bTypeError\b|Internal Server/;
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const inDialog = (d, text) => d.qa('[role=alertdialog] button, [role=dialog] button').find((b) => b.textContent.trim() === text);
const sharingPuts = (d) => d.requests.filter((r) => r.url === '/api/profile/sharing' && r.method === 'PUT');
const copied = (d) => { const out = []; Object.defineProperty(d.w.navigator, 'clipboard', { value: { writeText: async (v) => { out.push(v); } }, configurable: true }); return out; };

async function mountShare(d, spies = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiaryShare } = await d.ssr('/src/v2/surfaces/DiaryShare.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings: spies.openSettings || (() => {}), closeSettings: spies.closeSettings, layout: {}, setLayout() {} };
  await d.mount(d.React.createElement(ShellContext.Provider, { value: shell }, d.React.createElement(DiaryShare)));
  await d.settle(100);
}
const toggle = (d) => d.q('button[role=switch][aria-label="Share my Diary files"]');

// ── E7 sharing ─────────────────────────────────────────────────────────────────────────────

test('sharing starts off; turning it on needs the plain-http tick, then shows the address and what to do next', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    const spies = { opened: [] }; spies.openSettings = (c) => spies.opened.push(c);
    await mountShare(d, spies);
    assert.match(d.text(), /Sharing is off/);
    assert.equal(toggle(d).getAttribute('aria-checked'), 'false');
    assert.equal(toggle(d).disabled, true, 'held until the person says they understand the plain-http risk');
    await d.click(d.q('button[role=switch][aria-label="I understand the password is not encrypted"]'));
    assert.equal(toggle(d).disabled, false);
    await d.click(toggle(d));
    await d.settle(100);
    assert.deepEqual(sharingPuts(d).map((r) => r.body), [{ scope: 'lan', acknowledgeCleartext: true }]);
    assert.match(d.text(), /Sharing is on \(on your own network\)/);
    assert.ok(d.qa('textarea').some((t) => t.value === 'http://noevia.local:8022/dav/sam'), 'the address is shown');
    const out = copied(d);
    await d.click(d.qa('button').find((b) => b.getAttribute('aria-label') === 'Copy Address'));
    await d.settle(30);
    assert.deepEqual(out, ['http://noevia.local:8022/dav/sam'], 'the copy button copies the address');
    await d.click(button(d, 'Open Devices to make an app password'));
    assert.deepEqual(spies.opened, ['Devices'], 'a link to Settings > Devices, where the app password is made');
  });
});

test('sharing can be turned OFF here; it asks first with the consequence, and cancel changes nothing', async () => {
  const w = world({ sharing: { available: true, scope: 'lan', endpointScope: 'lan', cleartext: true, port: 8022, url: 'http://noevia.local:8022/dav/sam', eligible: true } });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    await mountShare(d);
    assert.match(d.text(), /Sharing is on \(on your own network\)/);
    assert.equal(toggle(d).getAttribute('aria-checked'), 'true');
    await d.click(toggle(d));
    const dialog = d.q('[role=alertdialog]');
    assert.match(dialog.textContent, /Turn off file sharing\?/);
    assert.match(dialog.textContent, /stop reaching your Diary files until you turn sharing on again/);
    assert.match(dialog.textContent, /nothing in your Diary is changed or deleted/);
    await d.click(inDialog(d, 'Cancel'));
    assert.equal(sharingPuts(d).length, 0, 'cancel sends nothing');
    await d.click(toggle(d));
    await d.click(inDialog(d, 'Turn off sharing'));
    await d.settle(100);
    assert.deepEqual(sharingPuts(d).map((r) => r.body.scope), ['off']);
    assert.equal(w.st.sharing.scope, 'off');
    assert.match(d.text(), /File sharing is off\. Apps can no longer reach your Diary files this way/);
    assert.equal(toggle(d).getAttribute('aria-checked'), 'false');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0, 'a member never asks an administrator route');
  });
});

test('sharing that is on can always be turned off, even when the server no longer offers it', async () => {
  const w = world({ sharing: { available: false, scope: 'lan', endpointScope: 'lan', cleartext: true, url: '', eligible: true, reasonId: 'not-configured' } });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    await mountShare(d);
    assert.equal(toggle(d).disabled, false, 'the off switch is never taken away');
  });
});

test('where sharing cannot be turned on, the switch is held and says why in plain words', async () => {
  for (const [sharing, why] of [
    [{ available: false, scope: 'off', cleartext: false, url: '', eligible: true, reasonId: 'not-configured' }, /not set up to share files yet/],
    [{ available: true, scope: 'off', endpointScope: 'lan', cleartext: false, url: '', eligible: false }, /only works when your Diary is turned on and kept on this server/],
  ]) {
    const w = world({ sharing });
    await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
      await mountShare(d);
      assert.equal(toggle(d).disabled, true);
      assert.match(d.text(), why);
    });
  }
});

test('sharing failures show fixed plain sentences and leave the state alone', async () => {
  const w = world({ sharingFails: true });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    await mountShare(d);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /Device access could not be checked right now/);
    assert.doesNotMatch(alert, LEAK);
    w.st.sharingFails = false; w.st.sharing = { ...w.st.sharing, scope: 'lan', cleartext: false };
    w.st.sharingPutFails = true;
    await d.click(button(d, 'Try again'));
    await d.settle(100);
    await d.click(toggle(d));
    await d.click(inDialog(d, 'Turn off sharing'));
    await d.settle(100);
    const alert2 = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert2, /File sharing could not be turned off\. Nothing was changed/);
    assert.doesNotMatch(alert2, LEAK);
    assert.equal(w.st.sharing.scope, 'lan', 'still on');
  });
});

// ── E7 connectors ──────────────────────────────────────────────────────────────────────────

test('a connector: named, made, its credential shown once in page memory only, then revoked after a confirm', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    await mountShare(d);
    assert.match(d.text(), /No app is connected/);
    assert.equal(button(d, 'Add connector').disabled, true, 'a name is needed');
    await d.setValue(d.q('#diary-connector-name'), 'Diary on my phone');
    await d.click(button(d, 'Add connector'));
    await d.settle(120);
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/profile/diary-connectors' && r.method === 'POST').map((r) => r.body), [{ name: 'Diary on my phone' }]);
    const secrets = d.qa('textarea').map((t) => t.value);
    assert.ok(secrets.includes('qa-connector-secret-7h2k9'), 'the credential is shown');
    assert.ok(secrets.includes(`${d.w.location.origin}/api/diary-connector`), 'with the address to enter');
    assert.match(d.q('[aria-label="New connector: what to enter"]').textContent, /shown only this once/);
    // Page memory only: never the browser's storage.
    for (const store of [d.w.localStorage, d.w.sessionStorage]) for (let i = 0; i < store.length; i++) assert.doesNotMatch(store.getItem(store.key(i)) || '', /qa-connector-secret/, 'the credential is not stored');
    assert.match(d.q('ul[aria-label="Connectors"]').textContent, /Diary on my phone/);
    await d.click(button(d, 'Done'));
    assert.equal(d.qa('textarea').some((t) => /qa-connector-secret/.test(t.value)), false, 'gone once dismissed, and cannot be shown again');
    // Revoke asks first.
    await d.click(d.qa('button').find((b) => b.getAttribute('aria-label') === 'Revoke Diary on my phone'));
    assert.match(d.q('[role=alertdialog]').textContent, /That app stops being able to read or write your Diary right away/);
    await d.click(inDialog(d, 'Cancel'));
    assert.equal(w.st.connectors.length, 1, 'cancel revokes nothing');
    await d.click(d.qa('button').find((b) => b.getAttribute('aria-label') === 'Revoke Diary on my phone'));
    await d.click(inDialog(d, 'Revoke'));
    await d.settle(100);
    assert.equal(w.st.connectors.length, 0);
    assert.match(d.text(), /No app is connected/);
  });
});

test('connector failures show fixed plain sentences and keep nothing half-made on screen', async () => {
  const w = world({ connectorMakeFails: true });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    await mountShare(d);
    await d.setValue(d.q('#diary-connector-name'), 'X');
    await d.click(button(d, 'Add connector'));
    await d.settle(100);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /That connector could not be made/);
    assert.doesNotMatch(alert, LEAK);
    assert.equal(d.qa('textarea').length > 0 && d.qa('textarea').some((t) => /secret/.test(t.value)), false);
  });
  const w2 = world({ connectorFails: true });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w2.handler }, async (d) => {
    await mountShare(d);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /Your connectors could not be loaded/);
    assert.doesNotMatch(alert, LEAK);
  });
  const w3 = world({ connectors: [{ id: 'dc9', name: 'Old app', createdAt: 1700000000000 }], connectorRevokeFails: true });
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w3.handler }, async (d) => {
    await mountShare(d);
    await d.click(d.qa('button').find((b) => b.getAttribute('aria-label') === 'Revoke Old app'));
    await d.click(inDialog(d, 'Revoke'));
    await d.settle(100);
    assert.match(d.qa('[role=alert]').map((n) => n.textContent).join(' '), /That connector could not be revoked/);
    assert.match(d.text(), /Old app/, 'still listed');
  });
});

test('the link goes both ways: Devices opens the Diary’s Sharing tab and leaves the Settings page', async () => {
  const w = world({ sharing: { available: true, scope: 'lan', endpointScope: 'lan', cleartext: true, url: 'http://noevia.local:8022/dav/sam', eligible: true } });
  w.st.passwords = [];
  const orig = w.handler;
  const handler = (rel, method, body, req) => (rel === '/api/profile/app-passwords' ? { appPasswords: [] } : rel === '/api/features' ? { flags: {} } : orig(rel, method, body, req));
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DevicesPane } = await d.ssr('/src/v2/shell/DevicesPane.tsx');
    const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
    const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
    await d.mount(d.React.createElement(ShellContext.Provider, { value: shell }, d.React.createElement(DevicesPane)));
    await d.settle(120);
    assert.match(d.text(), /File sharing is on\. You can switch it off at any time in the Diary, under Sharing/);
    await d.click(button(d, 'Open Diary sharing'));
    // Settings is a page: the link is an address change, so there is nothing separate to close.
    assert.equal(d.w.location.hash, '#/diary/sharing');
  });
});

test('Sharing opens from the Diary’s address, the page names it, and the other sections stay unbuilt until asked for', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/sharing', handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiarySurface } = await d.ssr('/src/v2/surfaces/Diary.tsx');
    await d.mount(d.React.createElement(DiarySurface));
    await d.settle(150);
    assert.equal(d.q('h1').textContent, 'Sharing');
    assert.equal(d.qa('[role=tab]').length, 0, 'no row of tabs on the page');
    assert.ok(toggle(d));
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/diary/files')).length, 0, 'the Files tab was never opened, so no folder was read');
    assert.equal(d.requests.filter((r) => r.url === '/api/diary/context').length, 0, 'nor were the extras');
  });
});

// ── E4 extra attachments ───────────────────────────────────────────────────────────────────

async function mountExtras(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiaryExtras } = await d.ssr('/src/v2/surfaces/DiaryExtras.tsx');
  await d.mount(d.React.createElement(DiaryExtras));
  await d.settle(120);
}

test('extras are off by default: reading them changes nothing, and Set up makes the separate place', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w.handler }, async (d) => {
    await mountExtras(d);
    assert.match(d.text(), /Off by default/);
    assert.match(d.text(), /stored apart from your entries/);
    assert.match(d.text(), /Nothing extra is set up, so nothing extra is used/);
    assert.equal(d.requests.filter((r) => r.url === '/api/diary/context' && r.method === 'POST').length, 0, 'opening the tab sets nothing up');
    await d.click(button(d, 'Set up extra attachments'));
    await d.settle(150);
    assert.equal(d.requests.filter((r) => r.url === '/api/diary/context' && r.method === 'POST').length, 1);
    assert.match(d.q('ul[aria-label="Extra files"]').textContent, /notes\.md/);
    assert.ok(d.q('button[role=switch][aria-label="Core"]') && d.q('button[role=switch][aria-label="Web search"]'), 'tool sets are listed');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0);
  });
});

test('extras: a file is removed only after a confirm, with the consequence in words', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w.handler }, async (d) => {
    w.st.context = { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras', files: [{ name: 'Noevia/Diary extras/notes.md', source: 'upload', attachment: { id: 'a1', bytes: 900, group: 'Text', state: 'extracted' } }] };
    await mountExtras(d);
    await d.click(d.qa('button').find((b) => /^(Delete|Remove) notes\.md$/.test(b.getAttribute('aria-label') || '')));
    assert.match(d.q('[role=alertdialog]').textContent, /cannot be undone|Nothing else is deleted/);
    await d.click(inDialog(d, 'Cancel'));
    assert.equal(w.st.context.files.length, 1, 'cancel removes nothing');
    await d.click(d.qa('button').find((b) => /^(Delete|Remove) notes\.md$/.test(b.getAttribute('aria-label') || '')));
    await d.click(d.qa('[role=alertdialog] button').find((b) => /^(Delete file|Remove file)$/.test(b.textContent.trim())));
    await d.settle(150);
    assert.equal(w.st.context.files.length, 0);
    assert.equal(d.q('ul[aria-label="Extra files"]'), null);
  });
});

test('extras: nothing here adds a file; files added earlier stay listed and can be removed, and without any the tools stand alone', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w.handler }, async (d) => {
    const files = [{ name: 'Noevia/Diary extras/notes.md', source: 'upload', attachment: { id: 'a1', bytes: 900, group: 'Text', state: 'extracted' } }];
    w.st.context = { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras', files };
    await mountExtras(d);
    assert.equal(d.q('input[type=file]'), null);
    assert.equal(button(d, 'Add files'), undefined);
    assert.match(d.q('ul[aria-label="Extra files"]').textContent, /notes\.md/);
    assert.ok(d.qa('button').find((b) => /^(Delete|Remove) notes\.md$/.test(b.getAttribute('aria-label') || '')));
    assert.ok(d.requests.every((r) => r.method === 'GET'), 'opening it changes nothing');
  });
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w.handler }, async (d) => {
    w.st.context.files = [];
    await mountExtras(d);
    assert.equal(d.q('ul[aria-label="Extra files"]'), null);
    assert.ok(d.q('button[role=switch][aria-label="Core"]'));
  });
});

test('extras: a tool set is switched on and off on the extras place, and failures are fixed sentences', async () => {
  const w = world();
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w.handler }, async (d) => {
    w.st.context = { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras', files: [] };
    await mountExtras(d);
    const web = () => d.q('button[role=switch][aria-label="Web search"]');
    assert.equal(web().getAttribute('aria-checked'), 'false');
    await d.click(web());
    await d.settle(120);
    assert.deepEqual(w.st.context.toolboxes, ['core', 'web-search']);
    assert.equal(web().getAttribute('aria-checked'), 'true');
    w.st.extrasConfigFails = true;
    await d.click(web());
    await d.settle(120);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /That change could not be saved/);
    assert.doesNotMatch(alert, LEAK);
  });
  const w2 = world({ contextFails: true });
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: w2.handler }, async (d) => {
    await mountExtras(d);
    const alert = d.qa('[role=alert]').map((n) => n.textContent).join(' ');
    assert.match(alert, /The extra attachments could not be loaded/);
    assert.doesNotMatch(alert, LEAK);
  });
});

test('the sharing and extras screens log nothing and poll nothing', async () => {
  const fs = require('node:fs');
  const path = require('node:path');
  for (const f of ['DiaryShare.tsx', 'DiaryExtras.tsx']) {
    const src = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'surfaces', f), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
    assert.doesNotMatch(src, /console\.(log|info|warn|error|debug)/, `${f} logs`);
    assert.doesNotMatch(src, /setInterval|localStorage|sessionStorage/, `${f} polls or stores`);
  }
});

// ── The Diary's menu, and a Diary in the person's own storage ─────────────────────────────────

async function menu(d) {
  const { RailList } = await d.ssr('/src/v2/shell/Rail.tsx');
  await d.mount(d.React.createElement(RailList, { mode: 'diary', surface: 'diary', collapsed: false, rail: [], agentNav: {} }));
  await d.settle(80);
  return () => d.qa('[data-rail-list="diary"] button').map((b) => `${b.textContent.trim()}${b.getAttribute('aria-current') === 'page' ? '*' : ''}`);
}

test('the Diary’s menu holds its sections and marks the open one; Sharing is there only for a Diary on this server', async () => {
  const { sharingHidden } = await server.ssrLoadModule('/src/v2/lib/diary-storage-model.ts');
  assert.deepEqual(['local', 'nextcloud', 'webdav', 's3', null].map(sharingHidden), [false, true, true, true, null], 'one rule; a failed read is unknown');
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler: world().handler }, async (d) => {
    const rows = await menu(d);
    assert.deepEqual(rows(), ['Journal', 'Files', 'Sharing', 'Extras*']);
    await d.click(button(d, 'Files'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/diary/files');
    assert.deepEqual(rows(), ['Journal', 'Files*', 'Sharing', 'Extras']);
  });
  await withDom(server, { role: 'member', hash: '#/diary', handler: world({ storageKind: 'webdav' }).handler }, async (d) => {
    assert.deepEqual((await menu(d))(), ['Journal*', 'Files', 'Extras']);
  });
});

test('old addresses: Storage goes to Settings > Integrations, a hidden Sharing to Devices, and Back returns to the Diary', async () => {
  for (const [from, to] of [['storage', 'integrations'], ['sharing', 'devices']]) {
    await withDom(server, { role: 'member', hash: `#/diary/${from}`, handler: world({ storageKind: 'webdav' }).handler }, async (d) => {
      const { DiarySurface } = await d.ssr('/src/v2/surfaces/Diary.tsx');
      await d.mount(d.React.createElement(DiarySurface));
      await d.settle(200);
      assert.equal(d.w.location.hash, `#/settings/${to}`);
      d.w.history.back();
      await d.settle(200);
      assert.equal(d.w.location.hash, '#/diary', 'not the old address, which would lead away again');
    });
  }
});

test('with Sharing hidden, Settings > Devices lists the connectors and sharing that is still on, and both can be taken away', async () => {
  const mount = async (d) => { const { DiaryAccess } = await d.ssr('/src/v2/surfaces/DiaryShare.tsx'); await d.mount(d.React.createElement(DiaryAccess)); await d.settle(150); };
  const on = { available: true, scope: 'lan', endpointScope: 'lan', cleartext: true, url: 'https://files.example.invalid/dav/sam', eligible: false };
  await withDom(server, { role: 'member', handler: world({ storageKind: 'webdav', sharing: on, connectors: [{ id: 'c1', name: 'Notes app', createdAt: 1700000000000 }] }).handler }, async (d) => {
    await mount(d);
    assert.equal(toggle(d).getAttribute('aria-checked'), 'true');
    await d.click(toggle(d));
    await d.click(inDialog(d, 'Turn off sharing') ?? d.qa('[role=alertdialog] button').at(-1));
    await d.settle(100);
    assert.equal(sharingPuts(d).at(-1).body.scope, 'off');
    await d.click(d.q('button[aria-label="Revoke Notes app"]'));
    await d.click(d.qa('[role=alertdialog] button').at(-1));
    await d.settle(100);
    assert.ok(d.requests.some((r) => r.method === 'DELETE' && r.url === '/api/profile/diary-connectors/c1'));
  });
  await withDom(server, { role: 'member', handler: world({ storageKind: 'local' }).handler }, async (d) => {
    await mount(d);
    assert.equal(d.q('[data-diary-access]'), null, 'a Diary with its own Sharing entry is not listed twice');
  });
});

// ── The storage look-up gives no answer: who has access is still in view ──────────────────────

const REVOKE = 'button[aria-label="Revoke Notes app"]';
const withApp = (over) => world({ storageKind: 'webdav', connectors: [{ id: 'c1', name: 'Notes app', createdAt: 1700000000000 }], ...over });
/** The world with `look.up` deciding what the storage look-up answers. */
const looking = (w, look) => (rel, method, body, requests) => (rel === '/api/integrations/storage' ? look.up(() => w.handler(rel, method, body, requests)) : w.handler(rel, method, body, requests));
const failing = () => new Response('{"error":"boom"}', { status: 503, headers: { 'content-type': 'application/json' } });
/** The Diary's menu and, when `devices`, the list in Settings > Devices beside it, as with Settings open over the Diary. */
async function places(d, devices) {
  const { RailList } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { DiaryAccess } = await d.ssr('/src/v2/surfaces/DiaryShare.tsx');
  const h = d.React.createElement;
  await d.mount(h('div', null, h(RailList, { key: 'menu', mode: 'diary', surface: 'diary', collapsed: false, rail: [], agentNav: {} }), devices ? h(DiaryAccess, { key: 'devices' }) : null));
}
const inMenu = (d) => d.qa('[data-rail-list="diary"] button').some((b) => b.textContent.trim() === 'Sharing');

test('the storage look-up fails: the menu shows Sharing and Devices lists the connectors with Revoke', async () => {
  await withDom(server, { role: 'member', hash: '#/diary', handler: looking(withApp(), { up: failing }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    await places(d, true);
    await d.settle(200);
    assert.ok(inMenu(d));
    assert.ok(d.q(REVOKE));
  });
});

test('the storage look-up fails after an earlier "webdav": the open menu has no Sharing, so Devices lists the connectors with Revoke', async () => {
  const look = { up: (answer) => answer() };
  await withDom(server, { role: 'member', hash: '#/diary', handler: looking(withApp(), look) }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    await places(d, false);
    await d.settle(200);
    assert.equal(inMenu(d), false);
    look.up = failing;
    clearRequestCache();
    await places(d, true);
    await d.settle(200);
    assert.equal(inMenu(d), false, 'the menu behind Settings still goes by its own answer');
    assert.ok(d.q(REVOKE));
  });
});

test('a storage look-up that does not answer: nothing is drawn too early in the menu, and after a moment both places show who has access', async () => {
  await withDom(server, { role: 'member', hash: '#/diary', handler: looking(withApp(), { up: () => new Promise(() => {}) }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    await places(d, true);
    await d.settle(100);
    assert.equal(inMenu(d), false, 'no entry that might have to go again');
    await d.settle(1200);
    assert.ok(inMenu(d));
    assert.ok(d.q(REVOKE));
  });
});

// ── The Diary switched off for the account, and the words on the Devices page ────────────────

const SHARING_ON = { available: true, scope: 'lan', endpointScope: 'lan', cleartext: true, url: 'https://files.example.invalid/dav/sam', eligible: false };
/** The list in Settings > Devices, for an account with the Diary on or off, inside the shell. */
async function devicesList(d, diaryEnabled) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiaryAccess } = await d.ssr('/src/v2/surfaces/DiaryShare.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', diaryEnabled }, signOut: async () => {}, setDiaryEnabled() {} };
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  await d.mount(h(SessionContext.Provider, { value: session }, h(ShellContext.Provider, { value: shell }, h(DiaryAccess))));
  await d.settle(200);
}
// Yes or no, not the element: a failing comparison would try to print the whole page.
const addForm = (d) => !!d.q('#diary-connector-name');

test('the Diary switched off: Devices lists what still has access, wherever the Diary is kept, with Revoke and without Add', async () => {
  for (const storageKind of ['webdav', 'local']) {
    await withDom(server, { role: 'member', handler: withApp({ storageKind, sharing: SHARING_ON }).handler }, async (d) => {
      await devicesList(d, false);
      assert.ok(d.q(REVOKE), storageKind);
      assert.equal(addForm(d), false, 'no Add');
      assert.equal(!!button(d, 'Add connector'), false);
      assert.equal(toggle(d)?.getAttribute('aria-checked'), 'true', 'sharing that is still on is there too');
      await d.click(d.q(REVOKE));
      await d.click(d.qa('[role=alertdialog] button').at(-1));
      await d.settle(100);
      assert.ok(d.requests.some((r) => r.method === 'DELETE' && r.url === '/api/profile/diary-connectors/c1'));
      assert.match(d.text(), /No app is connected/);
    });
  }
  await withDom(server, { role: 'member', handler: world({ storageKind: 'webdav' }).handler }, async (d) => {
    await devicesList(d, false);
    assert.equal(d.q('[data-diary-access]')?.childNodes.length, 0, 'nothing has access, nothing is shown');
  });
});

test('the Diary switched off and the list cannot be read: that is said, not left out', async () => {
  const w = withApp();
  const handler = (rel, method, body, requests) => (rel === '/api/profile/diary-connectors' && method === 'GET' ? failing() : w.handler(rel, method, body, requests));
  await withDom(server, { role: 'member', handler }, async (d) => {
    await devicesList(d, false);
    assert.ok(d.qa('[role=alert]').length > 0);
    assert.equal(addForm(d), false);
  });
});

test('the Diary on, in own storage: Devices still offers Add, and its words do not send you to the page you are on', async () => {
  await withDom(server, { role: 'member', handler: withApp({ sharing: SHARING_ON }).handler }, async (d) => {
    await devicesList(d, true);
    assert.ok(d.q(REVOKE));
    assert.ok(addForm(d));
    assert.match(d.text(), /You can make one further up on this page/);
    assert.doesNotMatch(d.text(), /Settings › System › Devices/);
    assert.equal(d.qa('button').some((b) => /^Open Devices/.test(b.textContent.trim())), false);
  });
  // Unknown storage: sharing may be switched on here as well.
  const w = withApp({ sharing: { ...SHARING_ON, eligible: true } });
  await withDom(server, { role: 'member', handler: looking(w, { up: failing }) }, async (d) => {
    await devicesList(d, true);
    await d.click(toggle(d));
    await d.click(d.qa('[role=alertdialog] button').at(-1));
    await d.settle(100);
    assert.match(d.text(), /“Connect a device” at the top of this page/);
    assert.doesNotMatch(d.text(), /Settings › System › Devices/);
  });
});

test('the Diary switched off: a line above the list says that the apps cannot read it now, only while there are any and only while it is off', async () => {
  const line = (d) => d.q('[data-diary-off]')?.textContent ?? '';
  await withDom(server, { role: 'member', handler: withApp().handler }, async (d) => {
    await devicesList(d, false);
    assert.equal(line(d), 'Your Diary is off, so these apps can’t read it now. They can again when you switch it on.');
    assert.equal(d.q('[data-diary-off]').nextElementSibling.tagName, 'UL', 'right above the list');
    await d.click(d.q(REVOKE));
    await d.click(d.qa('[role=alertdialog] button').at(-1));
    await d.settle(100);
    assert.equal(line(d), '', 'the last app is gone, so is the line');
  });
  await withDom(server, { role: 'member', handler: withApp().handler }, async (d) => {
    await devicesList(d, true);
    assert.equal(!!d.q(REVOKE), true);
    assert.equal(line(d), '');
  });
});
