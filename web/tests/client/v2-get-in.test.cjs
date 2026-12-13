'use strict';
const srcPath = require('./src-path.cjs');
// Parity group 1, "Get in" (docs/qa/v2-parity-matrix-2026-11-29.md B2, B5, B6, B8): passkey sign-in, invitation links,
// password recovery links and adding a passkey in Settings > Security, all inside v2. Pure rules live in
// src/v2/lib/get-in-model.ts and the ceremonies in src/v2/data/passkeys.ts (plain TypeScript, loaded directly);
// components are rendered in jsdom through Vite's SSR pipeline. WebAuthn itself cannot run headless: the browser
// prompt is a stub here.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..');
const V2 = srcPath('v2');
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');

// One Vite SSR server loads every module (the sources import each other without file extensions).
let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
});
test.after(async () => { await server.close(); });
const loaded = new Map();
const ssr = (p) => { if (!loaded.has(p)) loaded.set(p, server.ssrLoadModule(p)); return loaded.get(p); };

// ── 1. Pure rules ────────────────────────────────────────────────────────────────────────────

test('address links: recovery wins over invite, empty tokens are ignored, the token comes off the address', async () => {
  const { readEntryLink, addressWithoutEntryParams, hasEntryParams } = await ssr('/src/v2/lib/get-in-model.ts');
  assert.deepEqual(readEntryLink('?invite=abc123'), { kind: 'invite', token: 'abc123' });
  assert.deepEqual(readEntryLink('?recovery=xyz'), { kind: 'recovery', token: 'xyz' });
  assert.deepEqual(readEntryLink('?invite=a&recovery=b'), { kind: 'recovery', token: 'b' }, 'classic checks recovery first');
  assert.equal(readEntryLink(''), null);
  assert.equal(readEntryLink('?invite='), null);
  assert.equal(readEntryLink('?invite=%20%20'), null);
  assert.equal(readEntryLink('?other=1'), null);
  assert.equal(hasEntryParams('?x=1&invite=t'), true);
  assert.equal(hasEntryParams('?x=1'), false);
  assert.equal(addressWithoutEntryParams({ pathname: '/ui-v2.html', search: '?invite=secret', hash: '#/chat' }), '/ui-v2.html#/chat');
  assert.equal(addressWithoutEntryParams({ pathname: '/', search: '?a=1&recovery=secret&b=2', hash: '' }), '/?a=1&b=2');
  assert.doesNotMatch(addressWithoutEntryParams({ pathname: '/', search: '?invite=secret', hash: '' }), /secret/);
});

test('passkey support: needs the browser API and a real host name', async () => {
  const { passkeySupport } = await ssr('/src/v2/lib/get-in-model.ts');
  assert.equal(passkeySupport({ hostname: 'noevia.example.com', hasCredentialApi: true }), 'ok');
  assert.equal(passkeySupport({ hostname: 'localhost', hasCredentialApi: true }), 'ok');
  assert.equal(passkeySupport({ hostname: 'noevia.example.com', hasCredentialApi: false }), 'no-browser');
  assert.equal(passkeySupport({ hostname: '10.250.0.130', hasCredentialApi: true }), 'ip-address');
  assert.equal(passkeySupport({ hostname: '[::1]', hasCredentialApi: true }), 'ip-address');
});

test('new password: the same 12 to 128 limits as classic, said in words', async () => {
  const { newPasswordProblem, MIN_PASSWORD_LENGTH, MAX_PASSWORD_LENGTH } = await ssr('/src/v2/lib/get-in-model.ts');
  assert.equal(MIN_PASSWORD_LENGTH, 12);
  assert.equal(MAX_PASSWORD_LENGTH, 128);
  assert.match(newPasswordProblem('short'), /at least 12 characters/);
  assert.match(newPasswordProblem('x'.repeat(11)), /at least 12/);
  assert.equal(newPasswordProblem('x'.repeat(12)), null);
  assert.equal(newPasswordProblem('x'.repeat(128)), null);
  assert.match(newPasswordProblem('x'.repeat(129)), /too long/);
});

test('passkey errors are plain words: cancelled prompt, no passkey, server trouble; raw text never shows', async () => {
  const { passkeyErrorMessage } = await ssr('/src/v2/lib/get-in-model.ts');
  const named = (name, message = 'The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.') => Object.assign(new Error(message), { name });
  const cancelled = passkeyErrorMessage(named('NotAllowedError'), 'prompt', 'sign-in');
  assert.match(cancelled, /closed or timed out/);
  assert.doesNotMatch(cancelled, /w3\.org|NotAllowedError|operation either/);
  assert.match(passkeyErrorMessage(named('AbortError'), 'prompt', 'add'), /no passkey was added/);
  assert.match(passkeyErrorMessage(named('InvalidStateError'), 'prompt', 'add'), /already has a passkey/);
  assert.match(passkeyErrorMessage(named('SecurityError'), 'prompt', 'sign-in'), /cannot use passkeys/);
  assert.match(passkeyErrorMessage(new Error('weird'), 'prompt', 'sign-in'), /could not use a passkey/);
  // The server could not start the sign-in: usually the username has no passkey here.
  assert.match(passkeyErrorMessage(new Error('POST /api/auth/login/passkey/options failed: 404'), 'options', 'sign-in'), /no passkey for that username on this site/);
  assert.equal(passkeyErrorMessage(new Error('No passkey is registered for that account.'), 'options', 'sign-in'), 'No passkey is registered for that account.', 'a sentence written for people is kept');
  assert.match(passkeyErrorMessage(new TypeError('HTTP 500'), 'verify', 'sign-in'), /could not check that passkey/);
  assert.match(passkeyErrorMessage(new Error('stub: boom at x.js:12'), 'register', 'add'), /could not save that passkey/);
  assert.match(passkeyErrorMessage('not even an Error', 'options', 'add'), /could not start adding a passkey/);
});

test('passkey names: classic numbering, trimmed, never empty', async () => {
  const { defaultPasskeyName, cleanPasskeyName, PASSKEY_NAME_MAX } = await ssr('/src/v2/lib/get-in-model.ts');
  assert.equal(defaultPasskeyName(0), 'Passkey 1');
  assert.equal(defaultPasskeyName(2), 'Passkey 3');
  assert.equal(cleanPasskeyName('  Work laptop  ', 1), 'Work laptop');
  assert.equal(cleanPasskeyName('   ', 1), 'Passkey 2');
  assert.equal(cleanPasskeyName('x'.repeat(200), 0).length, PASSKEY_NAME_MAX);
});

test('invitation and recovery failures explain what to do, and keep server sentences written for people', async () => {
  const { entryLinkErrorMessage } = await ssr('/src/v2/lib/get-in-model.ts');
  assert.match(entryLinkErrorMessage(new Error('POST /api/auth/invitations/accept failed: 400'), 'invite'), /Ask the person who invited you/);
  assert.match(entryLinkErrorMessage(new Error('HTTP 410'), 'recovery'), /reset link did not work/);
  assert.equal(entryLinkErrorMessage(new Error('That username is already taken.'), 'invite'), 'That username is already taken.');
});

// ── 2. The two passkey ceremonies, with the device prompt stubbed ────────────────────────────

const user = { id: 'u1', username: 'tester', displayName: 'Tester', role: 'member', disabled: false, diaryEnabled: true };
function deps(over = {}) {
  const calls = [];
  const d = {
    loginOptions: async (u) => { calls.push(['loginOptions', u]); return { options: { challenge: 'c' }, challengeToken: 'tok' }; },
    loginVerify: async (t, r) => { calls.push(['loginVerify', t, r]); return { user }; },
    registerOptions: async () => { calls.push(['registerOptions']); return { options: { challenge: 'r' }, challengeToken: 'rtok' }; },
    registerVerify: async (t, r, n) => { calls.push(['registerVerify', t, r, n]); return { verified: true }; },
    fetchSession: async () => { calls.push(['fetchSession']); return { user }; },
    startAuthentication: async (o) => { calls.push(['startAuthentication', o]); return { id: 'cred' }; },
    startRegistration: async (o) => { calls.push(['startRegistration', o]); return { id: 'newcred' }; },
    ...over,
  };
  return { d, calls };
}
const signIn = async (u, d) => (await ssr('/src/v2/data/passkeys.ts')).signInWithPasskey(u, d);
const addKey = async (n, d) => (await ssr('/src/v2/data/passkeys.ts')).addPasskey(n, d);

test('passkey sign-in follows classic: options, device prompt, verify, then read the session', async () => {
  const { d, calls } = deps();
  const signedIn = await signIn('tester', d);
  assert.deepEqual(signedIn, user);
  assert.deepEqual(calls.map((c) => c[0]), ['loginOptions', 'startAuthentication', 'loginVerify', 'fetchSession']);
  assert.deepEqual(calls[2], ['loginVerify', 'tok', { id: 'cred' }]);
});

test('a cancelled passkey prompt stops before the server is asked to verify, with a plain message', async () => {
  const { d, calls } = deps({ startAuthentication: async () => { throw Object.assign(new Error('The operation either timed out or was not allowed.'), { name: 'NotAllowedError' }); } });
  await assert.rejects(signIn('tester', d), (e) => /closed or timed out/.test(e.message) && !/operation either/.test(e.message));
  assert.ok(!calls.some((c) => c[0] === 'loginVerify'));
});

test('no passkey for the username: the server refusing the challenge is explained, not shown raw', async () => {
  const { d } = deps({ loginOptions: async () => { throw new Error('POST /api/auth/login/passkey/options failed: 400'); } });
  await assert.rejects(signIn('nobody', d), /no passkey for that username on this site/);
});

test('a server refusal at verify becomes a plain message', async () => {
  const { d } = deps({ loginVerify: async () => { throw new Error('HTTP 500'); } });
  await assert.rejects(signIn('tester', d), /could not check that passkey/);
});

test('adding a passkey sends the chosen name to the same registration endpoints classic uses', async () => {
  const { d, calls } = deps();
  await addKey('Work laptop', d);
  assert.deepEqual(calls.map((c) => c[0]), ['registerOptions', 'startRegistration', 'registerVerify']);
  assert.deepEqual(calls[2], ['registerVerify', 'rtok', { id: 'newcred' }, 'Work laptop']);
  const bad = deps({ startRegistration: async () => { throw Object.assign(new Error('x'), { name: 'NotAllowedError' }); } });
  await assert.rejects(addKey('x', bad.d), /no passkey was added/);
});

// ── 3. Components in jsdom ───────────────────────────────────────────────────────────────────

async function withDom(fn, { url = 'http://localhost/ui-v2.html', credentialApi = true, fetchImpl } = {}) {
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url, pretendToBeVisual: true });
  const w = dom.window;
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  if (credentialApi) w.PublicKeyCredential = function PublicKeyCredential() {};
  const saved = {};
  // The DOM classes React and Radix look up as globals.
  const domNames = Object.getOwnPropertyNames(w).filter((k) => /^(HTML|SVG)\w*Element$|^(Element|Node|Event|MouseEvent|KeyboardEvent|MutationObserver|DocumentFragment|CustomEvent|FocusEvent)$/.test(k));
  const names = ['window', 'document', 'localStorage', 'fetch', 'Headers', 'ResizeObserver', 'IS_REACT_ACT_ENVIRONMENT', ...domNames];
  for (const k of names) saved[k] = Object.getOwnPropertyDescriptor(global, k);
  Object.assign(global, { window: w, document: w.document, localStorage: w.localStorage, Headers: w.Headers, ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true });
  for (const k of domNames) Object.defineProperty(global, k, { value: w[k], configurable: true, writable: true });
  const requests = [];
  global.fetch = async (input, init = {}) => {
    const u = String(input);
    requests.push({ url: u, method: (init.method || 'GET').toUpperCase(), body: init.body ? JSON.parse(init.body) : undefined });
    return (fetchImpl || (() => new Response(JSON.stringify({ error: 'not signed in' }), { status: 401, headers: { 'content-type': 'application/json' } })))(u, init, requests);
  };
  const React = require('react');
  const { createRoot } = require('react-dom/client');
  const { act } = React;
  const root = createRoot(w.document.getElementById('root'));
  const mount = async (el) => { await act(async () => { root.render(el); }); };
  const settle = () => act(async () => { await new Promise((r) => setTimeout(r, 20)); });
  const type = async (el, value) => {
    await act(async () => {
      const set = Object.getOwnPropertyDescriptor(w.HTMLInputElement.prototype, 'value').set;
      set.call(el, value);
      el.dispatchEvent(new w.Event('input', { bubbles: true }));
    });
  };
  const click = (el) => act(async () => { el.dispatchEvent(new w.MouseEvent('click', { bubbles: true, cancelable: true })); });
  const submit = (form) => act(async () => { form.dispatchEvent(new w.Event('submit', { bubbles: true, cancelable: true })); });
  const q = (sel) => w.document.querySelector(sel);
  const byText = (tag, text) => [...w.document.querySelectorAll(tag)].find((n) => n.textContent.includes(text));
  // The tab's account binding is module state that outlives one test's window: each test starts as a tab bound to nobody (#1643).
  (await ssr('/src/shared/account-session.ts')).releaseTabAccount();
  try {
    return await fn({ React, load: ssr, mount, settle, type, click, submit, q, byText, w, requests });
  } finally {
    await act(async () => { root.unmount(); });
    for (const [k, d] of Object.entries(saved)) { if (d) Object.defineProperty(global, k, d); else delete global[k]; }
    dom.window.close();
  }
}
const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const signInProps = (over = {}) => ({
  onSubmit: async () => {}, onPasskey: async () => {}, onAcceptInvite: async () => {}, onResetPassword: async () => {}, onLeaveLink: () => {},
  error: undefined, notice: undefined, checking: false, passkeys: 'ok', link: null, ...over,
});

test('sign-in: with passkey support the primary button is "Sign in with a passkey" and the password form is behind "Use a password instead"', async () => {
  await withDom(async ({ React, load, mount, q, byText, click }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SignIn, signInProps()));
    const primary = q('button[type=submit]');
    assert.match(primary.textContent, /Sign in with a passkey/);
    assert.equal(q('input[type=password]'), null, 'no password box until asked');
    assert.match(q('form').textContent, /fingerprint, face or screen lock/);
    assert.doesNotMatch(q('form').textContent, /invitation|Use a passkey, set up/i);
    await click(byText('button', 'Use a password instead'));
    assert.ok(q('input[type=password]'));
    assert.match(q('button[type=submit]').textContent, /^Sign in$/);
    assert.ok(byText('button', 'Sign in with a passkey instead'));
  });
});

test('sign-in: no passkey support (old browser) shows only the password form; an IP address explains why', async () => {
  await withDom(async ({ React, load, mount, q }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SignIn, signInProps({ passkeys: 'no-browser' })));
    assert.ok(q('input[type=password]'));
    assert.doesNotMatch(q('form').textContent, /passkey/i);
    await mount(React.createElement(SignIn, signInProps({ passkeys: 'ip-address' })));
    assert.ok(q('input[type=password]'));
    assert.match(q('form').textContent, /Passkeys need Noevia.s web address/);
  });
});

test('sign-in: the passkey button needs a username, then hands it to the passkey flow; errors show as plain words', async () => {
  await withDom(async ({ React, load, mount, q, type, submit }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    const asked = [];
    await mount(React.createElement(SignIn, signInProps({ onPasskey: async (u) => { asked.push(u); } })));
    await submit(q('form'));
    assert.deepEqual(asked, []);
    assert.match(q('[role=alert]').textContent, /Enter your username first/);
    await type(q('input'), '  tester ');
    await submit(q('form'));
    assert.deepEqual(asked, ['tester']);
    await mount(React.createElement(SignIn, signInProps({ error: 'The passkey prompt was closed or timed out. Try again, or use your password.' })));
    assert.match(q('[role=alert]').textContent, /closed or timed out/);
  });
});

test('sign-in: after a password reset the screen says so', async () => {
  await withDom(async ({ React, load, mount, q }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SignIn, signInProps({ notice: 'Your password is changed. Sign in with the new one.' })));
    assert.match(q('[role=status]').textContent, /Your password is changed/);
  });
});

test('invitation form: "Accept your invitation" validates like classic and sends the same fields', async () => {
  await withDom(async ({ React, load, mount, q, byText, type, submit, click }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    const accepted = [];
    await mount(React.createElement(SignIn, signInProps({ link: { kind: 'invite', token: 'tok-1' }, onAccept: undefined, onAcceptInvite: async (f) => { accepted.push(f); } })));
    assert.match(q('h1').textContent, /Accept your invitation/);
    const [username, displayName, password] = q('form').querySelectorAll('input:not([role=switch])');
    await submit(q('form'));
    assert.equal(accepted.length, 0);
    assert.match(q('[role=alert]').textContent, /Choose a username/);
    await type(username, 'sam');
    await type(password, 'short');
    await submit(q('form'));
    assert.equal(accepted.length, 0);
    assert.match(q('[role=alert]').textContent, /at least 12 characters/);
    await type(password, 'a long enough password');
    await click(q('button[role=switch]'));
    await submit(q('form'));
    assert.deepEqual(accepted, [{ username: 'sam', displayName: 'sam', password: 'a long enough password', diaryEnabled: true }], 'display name falls back to the username, as classic does');
    await type(displayName, 'Sam Q');
    await submit(q('form'));
    assert.equal(accepted[1].displayName, 'Sam Q');
    assert.ok(byText('button', 'I already have an account'));
  });
});

test('recovery form: "Choose a new password" checks the length and passes only the password', async () => {
  await withDom(async ({ React, load, mount, q, type, submit }) => {
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    const reset = [];
    await mount(React.createElement(SignIn, signInProps({ link: { kind: 'recovery', token: 'rec-1' }, onResetPassword: async (p) => { reset.push(p); } })));
    assert.match(q('h1').textContent, /Choose a new password/);
    assert.equal(q('form').querySelectorAll('input').length, 1, 'no username box: the link already says who it is for');
    await type(q('input'), 'tiny');
    await submit(q('form'));
    assert.deepEqual(reset, []);
    await type(q('input'), 'a brand new password');
    await submit(q('form'));
    assert.deepEqual(reset, ['a brand new password']);
  });
});

test('the invitation link is read once, taken off the address, and the account is created with that token', async () => {
  const seen = [];
  await withDom(async ({ React, load, mount, settle, q, type, submit, requests, w }) => {
    const { SessionGate } = await load('/src/v2/data/session.tsx');
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SessionGate, { signIn: (p) => React.createElement(SignIn, p) }, React.createElement('p', { id: 'app' }, 'APP')));
    await settle();
    assert.equal(w.location.search, '', 'the token is no longer in the address bar');
    assert.equal(w.location.href.includes('secret-token'), false);
    assert.equal(w.localStorage.length + w.sessionStorage.length, 0, 'the token is kept in memory only');
    assert.match(q('h1').textContent, /Accept your invitation/);
    const [username, , password] = q('form').querySelectorAll('input:not([role=switch])');
    await type(username, 'newbie');
    await type(password, 'twelve chars at least');
    await submit(q('form'));
    await settle();
    const post = requests.find((r) => r.url === '/api/auth/invitations/accept');
    assert.deepEqual(post.body, { token: 'secret-token', username: 'newbie', displayName: 'newbie', password: 'twelve chars at least', diaryEnabled: false });
    assert.equal(q('#app').textContent, 'APP', 'signed in after accepting');
    seen.push('ok');
  }, {
    url: 'http://localhost/ui-v2.html?invite=secret-token#/chat',
    fetchImpl: (u) => (u === '/api/auth/invitations/accept' ? json({ user }) : json({ error: 'not signed in' }, 401)),
  });
  assert.deepEqual(seen, ['ok']);
});

test('a refused invitation keeps the form and explains in plain words', async () => {
  await withDom(async ({ React, load, mount, settle, q, type, submit, w }) => {
    const { SessionGate } = await load('/src/v2/data/session.tsx');
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SessionGate, { signIn: (p) => React.createElement(SignIn, p) }, React.createElement('p', null, 'APP')));
    await settle();
    const [username, , password] = q('form').querySelectorAll('input:not([role=switch])');
    await type(username, 'newbie');
    await type(password, 'twelve chars at least');
    await submit(q('form'));
    await settle();
    assert.match(q('h1').textContent, /Accept your invitation/);
    assert.match(q('[role=alert]').textContent, /Ask the person who invited you for a new one/);
    assert.doesNotMatch(q('[role=alert]').textContent, /\/api\/|failed: 410/);
    assert.equal(q('form').querySelectorAll('input:not([role=switch])')[0].value, 'newbie', 'what was typed is still there');
    assert.equal(w.location.search, '');
  }, {
    url: 'http://localhost/ui-v2.html?invite=expired',
    fetchImpl: (u) => (u === '/api/auth/invitations/accept' ? json({ error: 'POST /api/auth/invitations/accept failed: 410' }, 410) : json({ error: 'not signed in' }, 401)),
  });
});

test('the recovery link resets the password, then asks for a normal sign-in with a note', async () => {
  await withDom(async ({ React, load, mount, settle, q, type, submit, requests, w }) => {
    const { SessionGate } = await load('/src/v2/data/session.tsx');
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SessionGate, { signIn: (p) => React.createElement(SignIn, p) }, React.createElement('p', null, 'APP')));
    await settle();
    assert.equal(w.location.search, '');
    assert.match(q('h1').textContent, /Choose a new password/);
    await type(q('input'), 'my new long password');
    await submit(q('form'));
    await settle();
    const post = requests.find((r) => r.url === '/api/auth/recovery/complete');
    assert.deepEqual(post.body, { token: 'rec-secret', password: 'my new long password' });
    assert.match(q('h1').textContent, /Sign in to Noevia/);
    assert.match(q('[role=status]').textContent, /Your password is changed/);
  }, {
    url: 'http://localhost/ui-v2.html?recovery=rec-secret',
    fetchImpl: (u) => (u === '/api/auth/recovery/complete' ? json({ ok: true }) : json({ error: 'not signed in' }, 401)),
  });
});

test('passkey sign-in through the gate: a failed prompt shows plain words and leaves the screen usable', async () => {
  await withDom(async ({ React, load, mount, settle, q, type, submit }) => {
    const { SessionGate } = await load('/src/v2/data/session.tsx');
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SessionGate, { signIn: (p) => React.createElement(SignIn, p) }, React.createElement('p', null, 'APP')));
    await settle();
    await type(q('input'), 'nobody');
    await submit(q('form'));
    await settle();
    assert.match(q('[role=alert]').textContent, /no passkey for that username on this site/);
    assert.doesNotMatch(q('[role=alert]').textContent, /\/api\//);
    assert.match(q('button[type=submit]').textContent, /Sign in with a passkey/);
  }, { fetchImpl: (u) => (u === '/api/auth/login/passkey/options' ? json({ error: 'POST /api/auth/login/passkey/options failed: 404' }, 404) : json({ error: 'not signed in' }, 401)) });
});

test('with no invitation link and no passkey support, the gate shows the ordinary password sign-in', async () => {
  await withDom(async ({ React, load, mount, settle, q }) => {
    const { SessionGate } = await load('/src/v2/data/session.tsx');
    const { SignIn } = await load('/src/v2/shell/SignIn.tsx');
    await mount(React.createElement(SessionGate, { signIn: (p) => React.createElement(SignIn, p) }, React.createElement('p', null, 'APP')));
    await settle();
    assert.match(q('h1').textContent, /Sign in to Noevia/);
    assert.ok(q('input[type=password]'));
  }, { credentialApi: false });
});

test('Settings > Security: Add a passkey asks for a name (numbered like classic), then registers it; a failure keeps the box open', async () => {
  await withDom(async ({ React, load, mount, q, byText, type, click, submit }) => {
    const { PasskeysSection } = await load('/src/v2/shell/SettingsPanes.tsx');
    const added = [];
    const act = async (fn, done) => { try { await fn(); added.push(done); return true; } catch (e) { added.push(`ERR ${e.message}`); return false; } };
    const list = [{ id: 'pk1', name: 'QA passkey', deviceType: 'multiDevice', backedUp: true, createdAt: 1 }];
    await mount(React.createElement(PasskeysSection, { passkeys: list, act: (fn, done) => act(fn, done) }));
    assert.match(q('section').textContent, /QA passkey/);
    assert.match(q('section').textContent, /Synced across your devices/);
    assert.doesNotMatch(q('section').textContent, /classic page/);
    await click(byText('button', 'Add a passkey'));
    const nameBox = q('section form input');
    assert.equal(nameBox.value, 'Passkey 2');
    await type(nameBox, '  Work laptop ');
    await submit(q('section form'));
    // The device prompt cannot run in jsdom; the stub server refuses the first step, which must also read as plain words.
    assert.equal(added.length, 1);
    assert.match(added[0], /^ERR /);
    assert.doesNotMatch(added[0], /\/api\//);
    assert.ok(q('section form'), 'the name box stays open after a failure so the person can try again');
    assert.equal(q('section form input').value, '  Work laptop ');
  }, { fetchImpl: () => json({ error: 'x' }, 400) });
});

test('Settings > Security: Rename a passkey calls PATCH /api/auth/passkeys/:id, trims the name, and closes on success', async () => {
  const calls = [];
  await withDom(async ({ React, load, mount, q, byText, type, click, submit }) => {
    const { PasskeysSection } = await load('/src/v2/shell/SettingsPanes.tsx');
    const done = [];
    const act = async (fn, msg) => { try { await fn(); done.push(msg); return true; } catch (e) { done.push(`ERR ${e.message}`); return false; } };
    const list = [{ id: 'pk 1', name: 'QA passkey', deviceType: 'multiDevice', backedUp: true, createdAt: 1 }];
    await mount(React.createElement(PasskeysSection, { passkeys: list, act }));
    await click(byText('button', 'Rename'));
    const form = q('[data-passkey-rename-form]');
    assert.ok(form, 'rename form opens inline');
    const input = form.querySelector('input');
    assert.equal(input.value, 'QA passkey');
    const saveBtn = byText('button', 'Save', form);
    assert.equal(saveBtn.disabled, true, 'Save is disabled while name is unchanged');
    await type(input, '   ');
    assert.equal(saveBtn.disabled, true, 'Save is disabled for blank name');
    await type(input, '  Work MacBook  ');
    assert.equal(saveBtn.disabled, false, 'Save enables once name changed');
    await submit(form);
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, 'PATCH');
    assert.equal(calls[0].url, '/api/auth/passkeys/pk%201');
    assert.deepEqual(calls[0].body, { name: 'Work MacBook' });
    assert.deepEqual(done, ['Passkey renamed.']);
    assert.equal(q('[data-passkey-rename-form]'), null, 'rename form closes after success');
  }, {
    fetchImpl: (url, init = {}) => {
      calls.push({ url, method: init.method || 'GET', body: init.body ? JSON.parse(init.body) : null });
      return json({ ok: true }, 200);
    },
  });
});

test('Settings > Security: Rename passkey failure keeps the draft open and Cancel closes it', async () => {
  await withDom(async ({ React, load, mount, q, byText, type, click, submit }) => {
    const { PasskeysSection } = await load('/src/v2/shell/SettingsPanes.tsx');
    const done = [];
    const act = async (fn, msg) => { try { await fn(); done.push(msg); return true; } catch (e) { done.push(`ERR ${e.message}`); return false; } };
    const list = [{ id: 'pk1', name: 'QA passkey', deviceType: 'multiDevice', backedUp: true, createdAt: 1 }];
    await mount(React.createElement(PasskeysSection, { passkeys: list, act }));
    await click(byText('button', 'Rename'));
    const form = q('[data-passkey-rename-form]');
    const input = form.querySelector('input');
    await type(input, 'Studio key');
    await submit(form);
    assert.equal(done.length, 1);
    assert.match(done[0], /^ERR /);
    assert.ok(q('[data-passkey-rename-form]'), 'rename form stays open after failure');
    assert.equal(q('[data-passkey-rename-form] input').value, 'Studio key', 'draft is preserved');
    await click(byText('button', 'Cancel', q('[data-passkey-rename-form]')));
    assert.equal(q('[data-passkey-rename-form]'), null, 'Cancel closes the rename form');
  }, { fetchImpl: () => json({ error: 'Not found' }, 404) });
});

test('Settings > Security: no passkey button on an IP address, with the reason', async () => {
  await withDom(async ({ React, load, mount, q, byText }) => {
    const { PasskeysSection } = await load('/src/v2/shell/SettingsPanes.tsx');
    await mount(React.createElement(PasskeysSection, { passkeys: [], act: async () => true }));
    assert.equal(byText('button', 'Add a passkey'), undefined);
    assert.match(q('section').textContent, /Passkeys need Noevia.s web address/);
    assert.match(q('section').textContent, /No passkeys yet/);
  }, { url: 'http://10.250.0.130/ui-v2.html' });
});

test('v2 no longer sends sign-in, invitation, recovery or add-a-passkey to the classic page', () => {
  const signIn = read('shell', 'SignIn.tsx');
  assert.doesNotMatch(signIn, /Use a passkey, set up or accept an invitation on the classic page/);
  assert.doesNotMatch(signIn, /Setting up a brand-new Noevia server\?/, 'first-run setup (B3) is the v2 wizard now, not a link to the classic page');
  const panes = read('shell', 'SettingsPanes.tsx');
  assert.doesNotMatch(panes, /Add a passkey on the classic page/);
  assert.doesNotMatch(panes, /to="\/settings\/security"/);
  assert.match(read('main.tsx'), /<SignIn \{\.\.\.p\} \/>/);
  assert.match(read('main.tsx'), /guided=\{[\s\S]*<PasskeyOffer[\s\S]*<SetupWizard/);
});
