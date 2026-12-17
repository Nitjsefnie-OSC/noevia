'use strict';
// B3 first-run setup, B4 resumed onboarding (docs/qa/v2-parity-matrix-2026-11-29.md). Pure rules in src/v2/lib/setup-model.ts; the
// wizard and the session gate are rendered in jsdom through Vite SSR with a fetch stub that records every request (not a real
// browser: no layout, no real passkey prompt, no real network timing).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GOOD_CODE = 'good-code-1234';
const PASSWORD = 'correct horse battery staple';

/** A tiny server: setup status, first-account creation, the account's own record and the optional steps. */
function world(over = {}) {
  const st = {
    configured: false, signedIn: false, user: null, setupDone: [], failReadSteps: false, failOnboarding: false, failProvider: false, failDiary: false,
    backup: null, completeStatus: 403, publicOrigin: 'https://noevia.example.test', ...over,
  };
  const handler = (rel, method, body) => {
    if (rel === '/api/setup/status') return { configured: st.configured, publicOrigin: st.publicOrigin };
    if (rel === '/api/setup/complete' && method === 'POST') {
      if (body.setupCode !== GOOD_CODE) return json({ error: 'That setup code is not right.' }, st.completeStatus);
      st.configured = true; st.signedIn = true;
      st.user = { id: 'a1', username: body.username, displayName: body.displayName, role: 'admin', disabled: false, diaryEnabled: !!body.diaryEnabled, onboarded: false };
      return { user: st.user };
    }
    if (rel === '/api/auth/session') return st.signedIn ? { user: st.user } : json({ error: 'not signed in' }, 401);
    if (rel === '/api/auth/logout') { st.signedIn = false; return { ok: true }; }
    if (rel === '/api/profile/features' && method === 'PUT') { if (st.failDiary) return json({ error: 'HTTP 500 /api/profile/features' }, 500); st.user.diaryEnabled = !!body.diaryEnabled; return { diaryEnabled: st.user.diaryEnabled }; }
    if (rel === '/api/profile/onboarding' && method === 'POST') { if (st.failOnboarding) return json({ error: 'HTTP 500 /api/profile/onboarding' }, 500); st.user.onboarded = true; return { onboarded: true }; }
    if (rel === '/api/account/preferences') {
      if (method === 'PUT') { st.setupDone = body.setupDone; return { setupDone: st.setupDone }; }
      return st.failReadSteps ? json({}, 500) : { setupDone: st.setupDone };
    }
    if (rel === '/api/providers/test' && method === 'POST') return st.failProvider ? json({ error: 'POST /api/providers/test failed: 502' }, 502) : { ok: true, models: ['m1'] };
    if (rel === '/api/providers' && method === 'POST') { st.saved = [...(st.saved ?? []), { id: `p${(st.saved ?? []).length + 1}`, label: body.label }]; return st.saved[st.saved.length - 1]; }
    if (/^\/api\/providers\/p\d+$/.test(rel) && method === 'DELETE') { if (st.failDelete) return json({ error: 'HTTP 500 /api/providers' }, 500); st.saved = (st.saved ?? []).filter((r) => `/api/providers/${r.id}` !== rel); return { ok: true }; }
    if (rel === '/api/integrations/storage' && method === 'PUT') return { kind: 'local', baseUrl: '', username: '', corpusRoot: '' };
    if (rel === '/api/routing-default' && method === 'PUT') return { routing: body.routing, updated: 1 };
    if (rel === '/api/admin/offsite-backup') return st.backup ? st.backup : json({ error: 'Forbidden.' }, 403);
    return undefined;
  };
  return { st, handler };
}

async function gate(d, { passkeys = false } = {}) {
  if (passkeys) d.w.PublicKeyCredential = function PublicKeyCredential() {};
  const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
  const { SetupWizard } = await d.ssr('/src/v2/shell/SetupWizard.tsx');
  const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
  const h = d.React.createElement;
  await d.mount(h(SessionGate, {
    signIn: (p) => h(SignIn, p),
    guided: (p) => h(SetupWizard, { ...p, initialUser: p.user }),
  }, h('p', { id: 'app' }, 'APP')));
  await d.settle();
}

const heading = (d) => d.q('h1')?.textContent ?? '';
const field = (d, label) => { const l = d.qa('label').find((el) => el.textContent.includes(label)); return l ? (l.control ?? (l.htmlFor ? l.ownerDocument.getElementById(l.htmlFor) : null) ?? l.querySelector('input')) : undefined; };
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
const posts = (d, url) => d.requests.filter((r) => r.url === url && r.method !== 'GET');
const adminCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/admin/'));
const storedText = (d) => { const out = []; for (let i = 0; i < d.w.localStorage.length; i++) { const k = d.w.localStorage.key(i); out.push(k, d.w.localStorage.getItem(k)); } return out.join('\n'); };

// ── 1. Pure rules ────────────────────────────────────────────────────────────────────────────

test('setup is needed only when the server explicitly says it is not configured', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/setup-model.ts');
  assert.equal(m.setupNeed({ configured: false }), 'needed');
  assert.equal(m.setupNeed({ configured: true }), 'done');
  for (const odd of [undefined, null, {}, 'x', { configured: 'false' }, { configured: 0 }, []]) assert.equal(m.setupNeed(odd), 'unknown', JSON.stringify(odd));
});

test('steps: members skip the AI service and backups, fresh setups start with the welcome and account, passkeys only where they work', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/setup-model.ts');
  assert.deepEqual(m.stepsFor('fresh', { backup: true, passkey: true }), ['welcome', 'account', 'provider', 'diary', 'backup', 'prefs', 'passkey']);
  assert.deepEqual(m.stepsFor('fresh', { backup: false, passkey: false }), ['welcome', 'account', 'provider', 'diary', 'prefs']);
  assert.deepEqual(m.stepsFor('resume', { backup: true, passkey: true }), ['provider', 'diary', 'backup', 'prefs', 'passkey']);
  assert.deepEqual(m.stepsFor('invited', { backup: true, passkey: true }), ['diary', 'prefs', 'passkey']);
  assert.equal(m.modeForUser('member'), 'invited');
  assert.equal(m.modeForUser('admin'), 'resume');
  assert.equal(m.guessResumeStep('resume', false), 'provider');
  assert.equal(m.guessResumeStep('invited', false), 'diary');
  assert.equal(m.guessResumeStep('invited', true), 'prefs');
});

test('the address box and the account form say what is wrong in plain words', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/setup-model.ts');
  assert.equal(m.originAdvice('https://noevia.example.com').tone, 'good');
  assert.equal(m.originAdvice('http://localhost:8021').tone, 'note');
  assert.match(m.originAdvice('http://192.168.1.20:8021').text, /own network/);
  assert.equal(m.originAdvice('ftp://nope').tone, 'bad');
  assert.equal(m.originAdvice('not a url').tone, 'bad');
  const ok = { setupCode: 'x', origin: 'https://a.example.com', username: 'sam', password: PASSWORD };
  assert.equal(m.accountProblem(ok), null);
  assert.match(m.accountProblem({ ...ok, setupCode: ' ' }), /setup code/);
  assert.match(m.accountProblem({ ...ok, origin: 'ftp://nope' }), /https:\/\//);
  assert.match(m.accountProblem({ ...ok, username: '  ' }), /username/i);
  assert.match(m.accountProblem({ ...ok, password: 'short' }), /at least 12/);
});

test('a failed account creation shows a short server sentence, never a route name or status line', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/setup-model.ts');
  assert.equal(m.setupErrorMessage(new Error('That setup code is not right.')), 'That setup code is not right.');
  for (const raw of ['POST /api/setup/complete failed: 403', 'HTTP 500', 'TypeError: x', 'boom']) assert.equal(m.setupErrorMessage(new Error(raw)), 'The account could not be created. Check the setup code and the web address, then try again.', raw);
});

// ── 2. The gate: who may see the wizard ──────────────────────────────────────────────────────

test('a set-up server shows the sign-in screen, never the wizard', async () => {
  const { handler } = world({ configured: true });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Sign in to Noevia/);
    assert.doesNotMatch(d.text(), /Welcome to Noevia|setup code/i);
    assert.deepEqual(posts(d, '/api/setup/complete'), []);
  });
});

test('an unreadable or empty setup answer never opens the wizard (a wrong guess must not put a set-up server back into setup)', async () => {
  for (const broken of [() => json({}, 404), () => new Response('<html>oops</html>', { status: 502 }), () => { throw new Error('offline'); }, () => json({ configured: 'false' })]) {
    await withDom(server, { handler: (rel) => (rel === '/api/setup/status' ? broken() : undefined) }, async (d) => {
      await gate(d);
      assert.match(heading(d), /Sign in to Noevia/);
      assert.doesNotMatch(d.text(), /Welcome to Noevia/);
    });
  }
});

test('a normal signed-in user at #/setup sees the app, never the wizard, and no setup request is sent', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true, onboarded: true } });
  await withDom(server, { hash: '#/setup', handler }, async (d) => {
    await gate(d);
    assert.equal(d.q('#app')?.textContent, 'APP');
    assert.doesNotMatch(d.text(), /Welcome to Noevia|setup code|Create the first account/i);
    assert.deepEqual(posts(d, '/api/setup/complete'), []);
    assert.deepEqual(posts(d, '/api/profile/onboarding'), []);
    assert.equal(st.configured, true);
  });
  // "#/setup" is not a surface: it falls back to the chat, like any unknown address.
  await withDom(server, { hash: '#/setup', handler }, async (d) => {
    const { SURFACES } = await d.ssr('/src/v2/shell/routes.ts');
    assert.ok(!SURFACES.includes('setup'));
  });
});

test('an administrator who has finished setup is not sent back into it, whatever the address', async () => {
  const { handler } = world({ configured: true, signedIn: true, user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: true, onboarded: true } });
  await withDom(server, { hash: '#/setup', handler }, async (d) => {
    await gate(d);
    assert.equal(d.q('#app')?.textContent, 'APP');
    assert.deepEqual(adminCalls(d), []);
  });
});

// ── 3. First-run wizard (B3) ─────────────────────────────────────────────────────────────────

test('first run: welcome, then the account form; each mistake is said in words and nothing is sent until the form is right', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Welcome to Noevia/);
    assert.ok(d.q('[aria-label^="Step 1 of"]'), 'the progress says which step this is');
    await d.click(button(d, 'Get started'));
    assert.match(heading(d), /Create the first account/);
    assert.equal(field(d, 'One-time setup code').value, '', 'the code is never pre-filled');
    assert.equal(field(d, 'One-time setup code').type, 'password', 'the code is hidden like a password');
    assert.equal(field(d, 'Web address of this Noevia').value, 'https://noevia.example.test', 'the server’s own address fills the box');
    const submit = () => d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await submit();
    assert.match(d.text(), /one-time setup code/i);
    await d.setValue(field(d, 'One-time setup code'), GOOD_CODE);
    await d.setValue(field(d, 'Web address of this Noevia'), 'ftp://nope');
    await submit();
    assert.match(d.text(), /https:\/\//);
    await d.setValue(field(d, 'Web address of this Noevia'), 'http://192.168.1.20:8021');
    assert.match(d.text(), /only works on your own network/);
    await d.setValue(field(d, 'Username'), 'boss');
    await d.setValue(field(d, 'Password'), 'short');
    await submit();
    assert.match(d.text(), /at least 12 characters/);
    assert.deepEqual(posts(d, '/api/setup/complete'), [], 'nothing was sent while the form had a mistake');
  });
});

test('first run, the whole way: account, AI service skipped, Diary on this server, theme, passkey later, then the app', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await gate(d, { passkeys: true });
    await d.click(button(d, 'Get started'));
    await d.setValue(field(d, 'One-time setup code'), GOOD_CODE);
    await d.setValue(field(d, 'Username'), 'boss');
    await d.setValue(field(d, 'Your name (optional)'), 'The Boss');
    await d.setValue(field(d, 'Password'), PASSWORD);
    await d.click(d.q('button[aria-label="Turn on the Diary add-on"]'));
    await d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await d.settle();
    const [made] = posts(d, '/api/setup/complete');
    assert.deepEqual(made.body, { setupCode: GOOD_CODE, publicOrigin: 'https://noevia.example.test', username: 'boss', displayName: 'The Boss', password: PASSWORD, diaryEnabled: true });
    assert.match(heading(d), /Connect an AI service/);
    assert.equal(d.q('#app'), null, 'the wizard stays up until it is finished');

    // The AI service: skipped, recorded as passed on the account.
    await d.click(button(d, 'Skip for now'));
    await d.settle();
    assert.deepEqual(st.setupDone, ['provider']);
    assert.match(heading(d), /Your Diary/);
    await d.click(button(d, 'Keep my Diary on this server'));
    await d.settle();
    assert.match(d.text(), /Your Diary will be kept on this server/);
    assert.equal(posts(d, '/api/integrations/storage').length, 1);
    await d.click(button(d, 'Continue'));
    await d.settle();
    assert.deepEqual(st.setupDone, ['provider', 'diary']);

    // Theme and routing.
    assert.match(heading(d), /How it looks and behaves/);
    await d.click(d.q('[role=radio][aria-checked=false]'));
    await d.click(button(d, 'Save and continue'));
    await d.settle();
    assert.deepEqual(posts(d, '/api/routing-default').map((r) => r.body.routing), ['auto']);
    assert.deepEqual(st.setupDone, ['provider', 'diary', 'prefs']);

    // Passkey: later. This finishes setup and the page opens.
    assert.match(heading(d), /Sign in without a password/);
    await d.click(button(d, 'Set up later'));
    await d.settle();
    assert.equal(posts(d, '/api/profile/onboarding').length, 1);
    assert.equal(d.q('#app')?.textContent, 'APP');
    // The secrets never touched the browser's storage.
    assert.doesNotMatch(storedText(d), new RegExp(`${GOOD_CODE}|${PASSWORD}`));
    assert.match(storedText(d), /noevia-passkey-later:a1/, '"Set up later" is remembered for this account');
  });
});

test('a refused setup code keeps the form, says why in words, and does not throw the person out of the wizard', async () => {
  const { st, handler } = world({ completeStatus: 401 });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    await d.click(button(d, 'Get started'));
    await d.setValue(field(d, 'One-time setup code'), 'wrong');
    await d.setValue(field(d, 'Username'), 'boss');
    await d.setValue(field(d, 'Password'), PASSWORD);
    await d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await d.settle();
    assert.match(d.text(), /That setup code is not right\./);
    assert.match(heading(d), /Create the first account/, 'still in the wizard after a 401');
    assert.doesNotMatch(d.text(), /Your session ended/);
    assert.equal(st.configured, false);
  });
});

test('a failed account creation with only technical text shows the fixed plain line', async () => {
  const handler = (rel, method) => {
    if (rel === '/api/setup/status') return { configured: false, publicOrigin: '' };
    if (rel === '/api/setup/complete' && method === 'POST') return json({ error: 'POST /api/setup/complete failed: 500' }, 500);
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    await d.click(button(d, 'Get started'));
    await d.setValue(field(d, 'One-time setup code'), 'x');
    await d.setValue(field(d, 'Username'), 'boss');
    await d.setValue(field(d, 'Password'), PASSWORD);
    await d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await d.settle();
    assert.match(d.text(), /The account could not be created\. Check the setup code/);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
  });
});

test('if the saved service cannot be taken out after a failed test, the step says it was saved and where to remove it', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, failProvider: true, failDelete: true, user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    await d.setValue(field(d, 'Name'), 'My server');
    await d.setValue(field(d, 'Web address of the service'), 'http://machine-a:11434/v1');
    await d.click(button(d, 'Connect this service'));
    await d.settle();
    assert.match(d.text(), /It was saved, but the test failed and it could not be taken out again\. Remove it from the list/);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
    assert.equal(st.saved.length, 1, 'the row is still there, and the message says so');
  });
});

test('the AI service step keeps the service, proves it by its own id, takes it out when the test fails, and shows plain words', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, failProvider: true, user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Connect an AI service/);
    await d.setValue(field(d, 'Name'), 'My server');
    await d.setValue(field(d, 'Web address of the service'), 'http://host.docker.internal:11434/v1');
    await d.setValue(field(d, 'Key (if it needs one)'), 'sk-secret-key');
    await d.click(button(d, 'Connect this service'));
    await d.settle();
    assert.match(d.text(), /could not connect to that service/);
    assert.doesNotMatch(d.text(), /\/api\/|502/);
    assert.deepEqual(st.saved, [], 'a failed test leaves nothing saved: the row was taken out again');
    st.failProvider = false;
    await d.click(button(d, 'Connect this service'));
    await d.settle();
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/providers')).map((r) => `${r.method} ${r.url}`), ['POST /api/providers', 'POST /api/providers/test', 'DELETE /api/providers/p1', 'POST /api/providers', 'POST /api/providers/test']);
    assert.ok(d.requests.filter((r) => r.url === '/api/providers/test').every((r) => /^p\d+$/.test(r.body.providerId)), 'tested by the saved row\u2019s own id');
    assert.equal(posts(d, '/api/providers')[0].body.apiKey, 'sk-secret-key');
    assert.match(heading(d), /Your Diary/);
    assert.doesNotMatch(storedText(d), /sk-secret-key/);
    assert.equal(field(d, 'Key (if it needs one)'), undefined);
  });
});

test('the backup step shows only when the server offers it, and the Drive code and recovery key reuse the Backups page', async () => {
  const backup = { enabled: true, ready: true, reason: null, busy: null, schedule: 'daily', retention: '', destination: 'x', paths: 1, lastBackup: null, lastVerify: null, lastError: null, snapshots: 0, google: { configured: true, state: 'disconnected' } };
  const { st, handler } = world({ configured: true, signedIn: true, setupDone: ['provider', 'diary'], backup, user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Keep a safe copy/);
    assert.match(d.text(), /Connect Google Drive/);
    assert.ok(button(d, 'Show the recovery key'), 'the recovery key is behind a button, not shown');
    assert.equal(d.requests.filter((r) => r.url.includes('recovery-key')).length, 0, 'the key is not fetched until asked for');
    await d.click(button(d, 'Skip for now'));
    await d.settle();
    assert.match(heading(d), /How it looks and behaves/);
    assert.deepEqual(st.setupDone, ['provider', 'diary', 'backup']);
  });
  // No backup offered: the step is absent from the walk-through.
  const w2 = world({ configured: true, signedIn: true, setupDone: ['provider', 'diary'], user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler: w2.handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /How it looks and behaves/);
  });
});

// ── 4. Resume (B4) ───────────────────────────────────────────────────────────────────────────

test('an administrator who left setup half done resumes at the first step not passed', async () => {
  const { handler } = world({ configured: true, signedIn: true, setupDone: ['provider'], user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Your Diary/, 'the AI service was passed already');
    assert.equal(d.q('#app'), null);
  });
});

test('an invited member who has not finished gets the short walk-through: no AI service, no backups, and no administrator request', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d, { passkeys: true });
    assert.match(heading(d), /Your Diary/);
    assert.match(d.text(), /Your administrator looks after the shared models/);
    assert.doesNotMatch(d.text(), /Connect an AI service|Keep a safe copy/);
    assert.ok(d.q('[aria-label="Step 1 of 3"]'));
    await d.click(button(d, 'Continue'));
    await d.settle();
    assert.deepEqual(st.setupDone, ['diary']);
    await d.click(button(d, 'Skip for now'));
    await d.settle();
    assert.match(heading(d), /Sign in without a password/);
    await d.click(button(d, 'Set up later'));
    await d.settle();
    assert.equal(st.user.onboarded, true);
    assert.equal(d.q('#app')?.textContent, 'APP');
    assert.deepEqual(adminCalls(d), [], 'a member never asks for administrator pages');
  });
});

test('a member who turned the Diary on is resumed past the Diary choice when the record cannot be read', async () => {
  const { handler } = world({ configured: true, signedIn: true, failReadSteps: true, user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /How it looks and behaves/);
  });
});

test('a record that cannot be read still opens the wizard where the account shows it left off, and does not overwrite the record', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, failReadSteps: true, setupDone: ['diary'], user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.match(heading(d), /Your Diary/);
    await d.click(button(d, 'Continue'));
    await d.settle();
    assert.deepEqual(posts(d, '/api/account/preferences'), [], 'without the whole record nothing is saved over it');
    assert.deepEqual(st.setupDone, ['diary']);
  });
});

test('finishing that fails says so in plain words and keeps the person where they are', async () => {
  const { handler } = world({ configured: true, signedIn: true, failOnboarding: true, setupDone: ['diary', 'prefs'], user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d, { passkeys: true });
    await d.click(button(d, 'Set up later'));
    await d.settle();
    assert.match(d.text(), /Setup could not be finished\. Try again/);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
    assert.equal(d.q('#app'), null);
    assert.match(heading(d), /Sign in without a password/);
  });
});

test('a failed Diary choice is worded plainly and the choice is not changed on screen', async () => {
  const { handler } = world({ configured: true, signedIn: true, failDiary: true, setupDone: [], user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    await d.click(d.q('button[aria-label="Turn on the Diary"]'));
    await d.settle();
    assert.match(d.text(), /Your Diary choice could not be saved/);
    assert.equal(d.q('button[aria-label="Turn on the Diary"]').getAttribute('aria-checked'), 'false');
  });
});

test('"Sign out and finish later" signs out and shows the sign-in screen; the passed steps were recorded first', async () => {
  const { st, handler } = world({ configured: true, signedIn: true, user: { id: 'm1', username: 'ana', displayName: 'Ana', role: 'member', disabled: false, diaryEnabled: false, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    await d.click(button(d, 'Continue'));
    await d.click(button(d, 'Sign out and finish later'));
    await d.settle(80);
    assert.equal(posts(d, '/api/auth/logout').length, 1);
    assert.deepEqual(st.setupDone, ['diary']);
    assert.match(heading(d), /Sign in to Noevia/);
  });
});

test('Back returns to the step before, never into the account form', async () => {
  const { handler } = world({ configured: true, signedIn: true, setupDone: [], user: { id: 'a1', username: 'boss', displayName: 'Boss', role: 'admin', disabled: false, diaryEnabled: true, onboarded: false } });
  await withDom(server, { handler }, async (d) => {
    await gate(d);
    assert.equal(button(d, 'Back'), undefined, 'the first step has no Back');
    await d.click(button(d, 'Skip for now'));
    await d.settle();
    assert.match(heading(d), /Your Diary/);
    await d.click(button(d, 'Back'));
    assert.match(heading(d), /Connect an AI service/);
  });
});

test('v2 reuses classic’s own calls and records, and shows nothing of its own invention', () => {
  const fs = require('node:fs'); const path = require('node:path');
  const read = (p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', p), 'utf8');
  const wizard = read('shell/SetupWizard.tsx') + read('shell/SetupSteps.tsx');
  for (const call of ['completeSetup', 'completeOnboarding', 'saveSetupSteps', 'loadSetupSteps', 'connectProvider', 'putRoutingDefault', 'updateFeatures', 'saveStorage', 'fetchBackupStatus', 'connectDrive', 'addPasskey']) assert.ok(wizard.includes(call), call);
  assert.doesNotMatch(wizard, /localStorage|sessionStorage/, 'the wizard keeps no secret or answer in browser storage itself');
  assert.doesNotMatch(wizard, /console\./, 'nothing is logged');
});
