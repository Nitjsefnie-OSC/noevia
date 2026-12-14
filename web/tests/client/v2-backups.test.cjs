'use strict';
// G16 Backups and G15 Web address: administrator-only Settings panes. jsdom through Vite SSR with a fetch stub that records
// every request (not a real browser: no layout, no real clipboard, no real focus handling, no real pop-up windows).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOW = Date.UTC(2026, 10, 29, 3, 0, 0);
const STATUS = () => ({
  enabled: true, ready: true, reason: null, busy: null, schedule: 'daily', retention: '', destination: 'S3 bucket qa-backups', paths: 3,
  scheduleHour: 3, retentionPolicy: { daily: 7, weekly: 4, monthly: 6 },
  lastBackup: { at: NOW, id: 'b1', files: 1234, uploadedBytes: 5 * 1024 * 1024 },
  lastVerify: { at: NOW, verifiedAt: NOW, id: 'b1', files: 40 }, lastError: null, snapshots: 12,
  google: { configured: true, state: 'connected', email: 'owner@example.invalid', copy: { state: 'ok', at: NOW, message: '' } },
});
const KEY = 'QA-RECOVERY-KEY-0123456789';

function world(over = {}) {
  const st = { status: STATUS(), failStatus: false, failRun: false, failKey: false, keyFetches: 0, runs: 0, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/admin/offsite-backup' && method === 'GET') return st.failStatus ? json({ error: 'Stub: HTTP 500 /api/admin/offsite-backup' }, 500) : st.status;
    if (rel === '/api/admin/offsite-backup/run' && method === 'POST') {
      if (st.failRun) return json({ error: 'boom' }, 500);
      st.runs += 1; st.status.lastBackup = { at: NOW + 1000, id: 'b2', files: 1300, uploadedBytes: 1024 }; return { ok: true };
    }
    if (rel === '/api/admin/offsite-backup/verify' && method === 'POST') { st.status.lastVerify = { verifiedAt: NOW + 2000, id: 'b2', files: 50 }; return { ok: true }; }
    if (rel === '/api/admin/offsite-backup/recovery-key' && method === 'GET') { st.keyFetches += 1; return st.failKey ? json({ error: 'Error: x at /srv/a.js:1' }, 500) : new Response(`${KEY}\n`, { status: 200, headers: { 'content-type': 'text/plain' } }); }
    if (rel === '/api/admin/offsite-backup/new-store' && method === 'POST') { st.status.lastError = null; return { ok: true }; }
    if (rel === '/api/admin/offsite-backup/copy' && method === 'POST') { st.status.google.copy = { state: 'ok', at: NOW + 3000, message: '' }; return { ok: true }; }
    if (rel === '/api/admin/offsite-backup/google/disconnect' && method === 'POST') { st.status.google = { configured: true, state: 'disconnected' }; return { ok: true }; }
    if (rel === '/api/admin/offsite-backup/google/connect' && method === 'POST') { st.status.google = { configured: true, state: 'pending', userCode: 'ABCD-EFGH', verificationUrl: 'https://google.example.invalid/device' }; return st.status.google; }
    return undefined;
  };
  return { st, handler };
}

const adminRequests = (requests) => requests.filter((r) => r.url.startsWith('/api/admin/'));
const mountPane = async (d, file, name) => { const m = await d.ssr(file); await d.mount(d.React.createElement(m[name])); };
const dialogButton = (d, label) => [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === label);

test('an administrator sees the backup status in plain words: where, when, how big, whether restore was checked', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    const t = d.text();
    assert.match(t, /S3 bucket qa-backups/);
    assert.match(t, /Every day at 03:00/);
    assert.match(t, /7 daily, 4 weekly, 6 monthly/);
    assert.match(t, /1234 files, 5(\.0)? MB sent|1234 files, 5 MB sent|1234 files/);
    assert.match(t, /Passed .*40 files restored and checked/);
    assert.match(t, /owner@example\.invalid/);
    assert.doesNotMatch(t, /\/api\/|HTTP \d/);
  });
});

test('a member gets no Backups or Web address pane and sends zero /api/admin requests', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    const b = await d.ssr('/src/v2/shell/BackupsPane.tsx');
    const w = await d.ssr('/src/v2/shell/WebAddressPane.tsx');
    await d.mount(d.React.createElement('div', null, d.React.createElement(b.BackupsPane), d.React.createElement(w.WebAddressPane)));
    await d.settle();
    assert.equal(d.text().trim(), '');
    assert.deepEqual(adminRequests(d.requests), []);
  });
});

test('the Settings page lists Backups and Web address for an administrator only, and a member asking for them by name never reaches them', async () => {
  const { handler } = world();
  for (const [role, shows] of [['admin', true], ['member', false]]) {
    for (const category of ['Backups', 'Web address']) {
      await withDom(server, { role, hash: `#/settings/${category.toLowerCase().replace(/ /g, '-')}`, handler }, async (d) => {
        const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
        const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
        const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
        const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
        await d.mount(d.React.createElement(Host));
        await d.settle();
        const nav = [...d.w.document.querySelectorAll('button')].map((b) => b.textContent.trim());
        assert.equal(nav.includes('Backups'), shows);
        assert.equal(nav.includes('Web address'), shows);
        assert.equal(adminRequests(d.requests).some((r) => /offsite-backup|web-address/.test(r.url)), shows, `${role}/${category}`);
      });
    }
  }
});

test('Back up now runs one backup, shows a result and reads the status again', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Back up now'));
    await d.settle();
    assert.equal(st.runs, 1);
    assert.match(d.text(), /The backup finished/);
    assert.match(d.text(), /1300 files/);
  });
});

test('Check that a restore works posts to the verify route and says it does not touch live data', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    assert.match(d.text(), /does not touch anything that is live/);
    await d.click(d.byText('button', 'Check that a restore works'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.method === 'POST' && r.url === '/api/admin/offsite-backup/verify'));
    assert.match(d.text(), /50 files restored and checked/);
  });
});

test('the recovery key is fetched only when asked for, shown with a handling warning, copied, and gone after Hide; never kept in the browser', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const copied = [];
    Object.defineProperty(d.w.navigator, 'clipboard', { value: { writeText: async (v) => { copied.push(v); } }, configurable: true });
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    assert.equal(st.keyFetches, 0, 'not fetched just by opening the page');
    assert.match(d.text(), /Handle it like a password/);
    assert.equal(d.q('textarea'), null);
    await d.click(d.byText('button', 'Show the recovery key'));
    await d.settle();
    assert.equal(st.keyFetches, 1);
    assert.equal(d.q('textarea[aria-label="The recovery key"]').value, KEY);
    assert.match(d.text(), /Shown only here and only now/);
    await d.click(d.byText('button', 'Copy the key'));
    assert.deepEqual(copied, [KEY]);
    assert.match(d.text(), /Copied/);
    // Nothing is stored in the browser.
    const stored = JSON.stringify({ ...d.w.localStorage }) + JSON.stringify({ ...d.w.sessionStorage });
    assert.ok(!stored.includes(KEY));
    await d.click(d.byText('button', 'Hide it'));
    assert.equal(d.q('textarea'), null);
    assert.doesNotMatch(d.text(), new RegExp(KEY));
    // The file download link is classic's own.
    assert.equal(d.q('a[download]').getAttribute('href'), '/api/admin/offsite-backup/recovery-key');
  });
});

test('a failed recovery key read says it plainly and leaves the page usable', async () => {
  const { handler } = world({ failKey: true });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Show the recovery key'));
    await d.settle();
    assert.match(d.text(), /recovery key could not be loaded/);
    assert.doesNotMatch(d.text(), /\/srv|Error:|a\.js/);
    assert.ok(d.byText('button', 'Back up now'));
  });
});

test('a failed read of the status keeps the page usable with Try again, in plain words', async () => {
  const w = world({ failStatus: true });
  await withDom(server, { role: 'admin', handler: w.handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    assert.match(d.text(), /backup status could not be loaded/);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500|Stub/);
    w.st.failStatus = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.match(d.text(), /S3 bucket qa-backups/);
  });
});

test('a failed backup shows plain wording (never a bare server word) and the status is kept', async () => {
  const { handler } = world({ failRun: true });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Back up now'));
    await d.settle();
    assert.match(d.text(), /The backup did not finish\. Try again\./);
    assert.doesNotMatch(d.text(), /boom/);
    assert.match(d.text(), /S3 bucket qa-backups/);
  });
});

test('when backups cannot run, the reason is plain and the buttons are off', async () => {
  const st = STATUS(); st.ready = false; st.reason = 'Off'; st.reasonCode = 'off';
  const { handler } = world({ status: st });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    assert.match(d.text(), /switched off\. Turn them on under Settings > Features/);
    assert.equal(d.byText('button', 'Back up now').disabled, true);
    assert.equal(d.byText('button', 'Show the recovery key'), undefined, 'no key while backups are not ready');
  });
});

test('disconnecting Google Drive asks first and says what stays; Cancel sends nothing', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Disconnect Google Drive'));
    assert.match(d.text(), /Copies already in Drive stay there/);
    assert.equal(d.requests.some((r) => r.url.endsWith('/google/disconnect')), false);
    await d.click(dialogButton(d, 'Cancel'));
    assert.equal(d.requests.some((r) => r.url.endsWith('/google/disconnect')), false);
    await d.click(d.byText('button', 'Disconnect Google Drive'));
    await d.click(dialogButton(d, 'Disconnect'));
    await d.settle();
    assert.equal(st.status.google.state, 'disconnected');
    assert.ok(d.byText('button', 'Connect Google Drive'));
  });
});

test('connecting Google Drive shows the code and the Google link and keeps checking until it is approved', async () => {
  const st0 = STATUS(); st0.google = { configured: true, state: 'disconnected' };
  const { st, handler } = world({ status: st0 });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    d.w.open = () => ({ location: { href: '' }, close() {}, opener: null });
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Connect Google Drive'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.method === 'POST' && r.url === '/api/admin/offsite-backup/google/connect'));
    assert.equal(d.q('output[aria-label="Google code"]').textContent, 'ABCD-EFGH');
    assert.ok(d.q('a[href="https://google.example.invalid/device"]'));
    assert.match(d.text(), /This page updates by itself/);
    st.status.google = { configured: true, state: 'connected', email: 'owner@example.invalid', copy: null };
    await d.click(d.byText('button', 'Check now'));
    await d.settle();
    assert.match(d.text(), /owner@example\.invalid/);
  });
});

test('an empty backup place offers a new set of backups only after a confirm that says old backups are not recovered', async () => {
  const st0 = STATUS(); st0.lastError = { at: NOW, during: 'backup', message: 'The backup destination is empty but it had backups before.' };
  const { handler } = world({ status: st0 });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/BackupsPane.tsx', 'BackupsPane');
    await d.settle();
    await d.click(d.byText('button', 'Start a new set of backups here'));
    assert.match(d.text(), /Anything that was backed up there before is not recovered/);
    assert.equal(d.requests.some((r) => r.url.endsWith('/new-store')), false);
    await d.click(dialogButton(d, 'Start new backups'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.method === 'POST' && r.url === '/api/admin/offsite-backup/new-store'));
  });
});

// ---------- G15 Web address ----------
const ADDR = () => ({ origin: 'https://noevia.example.invalid', source: 'settings', previous: ['https://old.example.invalid'], rpId: 'noevia.example.invalid' });
function addrWorld(over = {}) {
  const st = { addr: ADDR(), failRead: false, unreachable: false, failRemove: false, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/admin/web-address' && method === 'GET') return st.failRead ? json({ error: 'Stub: HTTP 500' }, 500) : st.addr;
    if (rel === '/api/admin/web-address' && method === 'POST') {
      if (st.unreachable && !body.force) return json({ error: 'That address could not be reached from the server.', unreachable: true }, 400);
      st.addr = { ...st.addr, previous: [...st.addr.previous, st.addr.origin], origin: body.origin }; return st.addr;
    }
    if (rel === '/api/admin/web-address/remove' && method === 'POST') {
      if (st.failRemove) return json({ error: 'Error: x' }, 500);
      st.addr = { ...st.addr, previous: st.addr.previous.filter((o) => o !== body.origin) }; return st.addr;
    }
    return undefined;
  };
  return { st, handler };
}

test('Web address: shows the current and earlier addresses; saving normalises what was typed and sends classic\'s body', async () => {
  const { st, handler } = addrWorld();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    assert.match(d.text(), /https:\/\/noevia\.example\.invalid/);
    assert.match(d.text(), /https:\/\/old\.example\.invalid/);
    await d.setValue(d.q('#v2-web-address'), 'new.example.invalid/');
    await d.click(d.byText('button', 'Check and save'));
    await d.settle();
    const post = d.requests.find((r) => r.method === 'POST');
    assert.deepEqual(post.body, { origin: 'https://new.example.invalid', force: false });
    assert.equal(st.addr.origin, 'https://new.example.invalid');
    assert.match(d.text(), /Saved\. People should now open/);
  });
});

test('Web address: text that cannot be an address is stopped before anything is sent', async () => {
  const { handler } = addrWorld();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    await d.setValue(d.q('#v2-web-address'), 'not a web address');
    await d.click(d.byText('button', 'Check and save'));
    await d.settle();
    assert.match(d.text(), /does not look like a web address/);
    assert.equal(d.requests.some((r) => r.method === 'POST'), false);
  });
});

test('Web address: an unreachable address is refused first; "Save it anyway" needs a confirm that says what can go wrong', async () => {
  const { st, handler } = addrWorld({ unreachable: true });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    await d.setValue(d.q('#v2-web-address'), 'https://new.example.invalid');
    await d.click(d.byText('button', 'Check and save'));
    await d.settle();
    assert.match(d.text(), /could not be reached from the server/);
    assert.equal(st.addr.origin, 'https://noevia.example.invalid');
    await d.click(d.byText('button', 'Save it anyway'));
    assert.match(d.text(), /people may not be able to reach Noevia there/);
    assert.equal(d.requests.filter((r) => r.method === 'POST').length, 1, 'nothing more sent before the confirm');
    await d.click(dialogButton(d, 'Save anyway'));
    await d.settle();
    assert.deepEqual(d.requests.filter((r) => r.method === 'POST')[1].body, { origin: 'https://new.example.invalid', force: true });
    assert.equal(st.addr.origin, 'https://new.example.invalid');
  });
});

test('Web address: removing an earlier address is confirmed with its consequence, and Cancel sends nothing', async () => {
  const { st, handler } = addrWorld();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove https://old.example.invalid"]'));
    assert.match(d.text(), /Passkeys made at that address stop working there/);
    await d.click(dialogButton(d, 'Cancel'));
    assert.equal(d.requests.some((r) => r.url.endsWith('/remove')), false);
    await d.click(d.q('button[aria-label="Remove https://old.example.invalid"]'));
    await d.click(dialogButton(d, 'Remove address'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.url.endsWith('/remove')).body, { origin: 'https://old.example.invalid' });
    assert.deepEqual(st.addr.previous, []);
    assert.doesNotMatch(d.text(), /old\.example\.invalid/);
  });
});

test('Web address: a failed read or a failed removal is plain words, never a route or a status', async () => {
  const w1 = addrWorld({ failRead: true });
  await withDom(server, { role: 'admin', handler: w1.handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    assert.match(d.text(), /web address could not be loaded/);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500|Stub/);
    assert.ok(d.byText('button', 'Try again'));
  });
  const w2 = addrWorld({ failRemove: true });
  await withDom(server, { role: 'admin', handler: w2.handler }, async (d) => {
    await mountPane(d, '/src/v2/shell/WebAddressPane.tsx', 'WebAddressPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove https://old.example.invalid"]'));
    await d.click(dialogButton(d, 'Remove address'));
    await d.settle();
    assert.match(d.text(), /earlier address could not be removed/);
    assert.doesNotMatch(d.text(), /Error:/);
    assert.match(d.text(), /old\.example\.invalid/, 'the address is still listed');
  });
});
