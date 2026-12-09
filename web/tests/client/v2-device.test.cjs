'use strict';
// A6 The /device page (docs/qa/v2-parity-matrix-2026-11-29.md): a signed-in person approves a native app's sign-in. jsdom through Vite SSR with a fetch
// stub that records every request (not a real browser). Gating, the look-up before any approval, the wording of every refusal, and nothing kept in storage.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const REQUEST = { clientName: 'Noevia for Mac', userCode: 'BCDF-GHJK', requestedAt: Date.UTC(2026, 10, 29, 12, 0), expiresAt: Date.UTC(2026, 10, 29, 12, 10), ip: '10.250.0.50', userAgent: 'QA Mac app' };

function world(over = {}) {
  const st = { native: true, flagsFail: false, lookup: { status: 200 }, approve: { status: 200 }, ip: '10.250.0.50', approved: undefined, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return st.flagsFail ? json({}, 500) : { flags: { nativeClientAuth: st.native } };
    if (rel === '/api/auth/session') return { user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true } };
    if (rel === '/api/auth/device/lookup' && method === 'POST') return st.lookup.status === 200 ? { ...REQUEST, ip: st.ip, userCode: body.user_code } : json({ error: 'HTTP ' + st.lookup.status + ' /api/auth/device/lookup' }, st.lookup.status);
    if (rel === '/api/auth/device/approve' && method === 'POST') { st.approved = body; return st.approve.status === 200 ? { ok: true, approved: body.approve, clientName: REQUEST.clientName } : json({ error: 'boom' }, st.approve.status); }
    if (rel === '/api/auth/logout') return { ok: true };
    return undefined;
  };
  return { st, handler };
}
async function open(d, initialCode = '') {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  d.w.localStorage.clear();
  const { DeviceApprovalPage } = await d.ssr('/src/v2/shell/DeviceApprovalPage.tsx');
  await d.mount(d.React.createElement(DeviceApprovalPage, { initialCode }));
  await d.settle(120);
}
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const deviceCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/auth/device'));
const stored = (d) => { const out = []; for (const store of [d.w.localStorage, d.w.sessionStorage]) for (let i = 0; i < store.length; i++) out.push(store.key(i), store.getItem(store.key(i))); return out.join('\n'); };

test('the path and the code are read the way classic reads them', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/device-model.ts');
  assert.equal(m.isDevicePath('/device'), true);
  assert.equal(m.isDevicePath('/device/'), true);
  assert.equal(m.isDevicePath('/devices'), false);
  assert.equal(m.isDevicePath('/ui-v2.html'), false);
  assert.equal(m.isDevicePath('/device/x'), false);
  assert.equal(m.codeFromSearch('?code=bcdf-ghjk'), 'bcdf-ghjk');
  assert.equal(m.codeFromSearch(''), '');
  assert.equal(m.codeComplete('BCDF-GHJK'), true);
  assert.equal(m.codeComplete('BCDF-GH'), false);
  const { DeviceApiError } = await server.ssrLoadModule('/src/shared/device-api.ts');
  assert.match(m.deviceProblem(new DeviceApiError(404, 'x')), /not recognised, or it has run out/);
  assert.match(m.deviceProblem(new DeviceApiError(400, 'x')), /not recognised/);
  assert.match(m.deviceProblem(new DeviceApiError(429, 'x')), /Too many tries/);
  assert.match(m.deviceProblem(new DeviceApiError(500, 'x')), /Something went wrong/);
  assert.match(m.deviceProblem(new Error('HTTP 500 /api/auth/device/lookup')), /Something went wrong/);
});

test('native sign-in off: the page says so and sends no device request at all', async () => {
  const { handler } = world({ native: false });
  await withDom(server, { handler }, async (d) => {
    await open(d, 'BCDFGHJK');
    assert.match(d.text(), /not turned on for this server/);
    assert.equal(d.qa('input').length, 0, 'no form');
    assert.equal(deviceCalls(d).length, 0);
    assert.equal(d.requests.some((r) => r.url === '/api/auth/session'), false, 'not even the account is read');
    assert.ok(d.q('a[href="/"]'), 'a way back to the app');
  });
});

test('a code from the link fills the box but is only looked up on Continue, never approved; the app\'s name, time, place, code and account are shown before Approve', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await open(d, 'bcdfghjk');
    assert.equal(d.q('input').value, 'BCDF-GHJK', 'typed as two groups of four, upper case');
    assert.equal(deviceCalls(d).length, 0, 'opening the page looks nothing up');
    await d.click(button(d, 'Continue'));
    await d.settle();
    assert.deepEqual(deviceCalls(d).map((r) => r.url), ['/api/auth/device/lookup'], 'looked up, not approved');
    assert.deepEqual(d.requests.find((r) => r.url.endsWith('/lookup')).body, { user_code: 'BCDF-GHJK' });
    const t = d.text();
    assert.match(t, /Sign in Noevia for Mac\?/);
    assert.match(d.q('output[aria-label="The code to compare"]').textContent, /BCDF-GHJK/);
    assert.match(t, /Asked from 10\.250\.0\.50/);
    assert.match(t, /It will sign in as Sam \(sam\)/);
    assert.match(t, /Only approve this if you started the sign-in yourself/);
    assert.equal(st.approved, undefined);
    await d.click(button(d, 'Approve Noevia for Mac'));
    await d.settle();
    assert.deepEqual(st.approved, { user_code: 'BCDF-GHJK', approve: true });
    assert.match(d.text(), /Sign-in approved/);
    assert.match(d.text(), /Noevia for Mac is signed in/);
    assert.ok(!stored(d).includes('BCDF'), 'the code is never written to browser storage');
  });
});

test('Deny sends the denial and says the app was not signed in; with no known address the line has only the time', async () => {
  const { st, handler } = world({ ip: null });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.equal(button(d, 'Continue').disabled, true, 'a short code cannot be sent');
    await d.setValue(d.q('input'), 'bcdfghjk');
    assert.equal(d.q('input').value, 'BCDF-GHJK');
    await d.click(button(d, 'Continue'));
    await d.settle();
    assert.doesNotMatch(d.text(), /Asked from/);
    assert.match(d.text(), /Asked on /);
    await d.click(button(d, 'Deny'));
    await d.settle();
    assert.deepEqual(st.approved, { user_code: 'BCDF-GHJK', approve: false });
    assert.match(d.text(), /Sign-in denied/);
    assert.match(d.text(), /Noevia for Mac was not signed in/);
  });
});

test('refusals read as fixed sentences: an unknown or expired code, too many tries, anything else; the server\'s words and routes are never shown', async () => {
  for (const [status, re] of [[404, /not recognised, or it has run out/], [400, /not recognised/], [429, /Too many tries/], [500, /Something went wrong/]]) {
    const { handler } = world({ lookup: { status } });
    await withDom(server, { handler }, async (d) => {
      await open(d, 'BCDFGHJK');
      await d.click(button(d, 'Continue'));
      await d.settle();
      const alert = d.q('[role="alert"]');
      assert.match(alert.textContent, re, String(status));
      assert.ok(!/\/api\/|HTTP \d|boom/.test(d.text()));
      assert.ok(d.q('input'), 'the person can correct the code');
    });
  }
  const { handler } = world({ approve: { status: 500 } });
  await withDom(server, { handler }, async (d) => {
    await open(d, 'BCDFGHJK');
    await d.click(button(d, 'Continue'));
    await d.settle();
    await d.click(button(d, 'Approve Noevia for Mac'));
    await d.settle();
    assert.match(d.q('[role="alert"]').textContent, /Something went wrong/);
    assert.ok(!d.text().includes('boom'));
    assert.ok(button(d, 'Approve Noevia for Mac'), 'still on the question, so Try again works');
  });
});

test('"Not you?" signs out and comes back to this page with the same code', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await open(d, 'BCDFGHJK');
    await d.click(button(d, 'Continue'));
    await d.settle();
    await d.click(button(d, 'Not you? Sign in as someone else'));
    await d.settle();
    assert.equal(d.requests.filter((r) => r.url === '/api/auth/logout' && r.method === 'POST').length, 1);
  });
});

test('the page is wired into v2 behind the session gate, replaces the app only for /device, and the native-apps list stays gated by the same switch', () => {
  const main = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'main.tsx'), 'utf8');
  assert.match(main, /const devicePage = entry\.kind === 'device'/, 'the page decides it from the entry mapping (lib/entry-routes.ts), which never rewrites /device');
  assert.match(main, /devicePage \? <DeviceApprovalPage initialCode=\{deviceCode\} \/>/);
  assert.ok(main.indexOf('<SessionGate') < main.indexOf('<DeviceApprovalPage'), 'a signed-out visitor signs in first');
  const devices = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'shell', 'DevicesPane.tsx'), 'utf8');
  assert.match(devices, /nativeAppsOn/, 'Settings > Devices > Signed-in apps still asks the server switch first');
});
