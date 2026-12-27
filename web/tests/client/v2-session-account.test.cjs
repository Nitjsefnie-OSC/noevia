'use strict';
// v2 sign-in (src/v2/data/session.tsx) binds the tab to its account the way the legacy AuthGate does
// (#1643, #791, #905): the "signing in" marker goes out before the credential, the account is claimed
// on success, another tab's account change unmounts the v2 app, and the cached preferences of the
// previous account do not survive a dropped session or a sign-in as someone else.
// Rendered through the real SessionGate in an isolated jsdom realm with synthetic accounts only.
const nodeTest = require('node:test');
const test = (name, fn) => nodeTest(name, { timeout: 20000 }, fn);
const assert = require('node:assert/strict');
const path = require('node:path');
const { JSDOM, VirtualConsole } = require('jsdom');
const { build } = require('esbuild');

const MARKER = 'noevia:session-account';
const PREFS = 'noevia:account-preferences';
const A = { id: 'synthetic-user-a', username: 'synthetic-a', displayName: 'Synthetic A', role: 'member', disabled: false, diaryEnabled: false, onboarded: true };
const B = { ...A, id: 'synthetic-user-b', username: 'synthetic-b', displayName: 'Synthetic B' };
const CACHED_PREFS = JSON.stringify({ notifications: { replyFinished: false, approvalNeeded: false }, sendKey: 'mod-enter', locale: 'de-DE' });

let bundle;
async function mount(t, { probe = 401, login = null, search = '', more = {} } = {}) {
  bundle ??= build({
    stdin: {
      contents: `import {act} from 'react'; import {createRoot} from 'react-dom/client'; import {SessionGate, useSession} from './src/v2/data/session';
        const root=createRoot(document.getElementById('root'));
        let props=null, session=null;
        function App(){ session=useSession(); return <div id="app">app</div>; }
        export async function signOut(){let failure=null;await act(async()=>{try{await session.signOut();}catch(e){failure=String(e&&e.message||e);}});return failure;}
        export async function render(){await act(async()=>{root.render(<SessionGate signIn={(p)=>{props=p; return <div id="signin">{p.error ?? ''}</div>;}}><App/></SessionGate>);await new Promise(r=>setTimeout(r,0));});}
        export async function submit(u,p){await act(async()=>{await props.onSubmit(u,p);});}
        export async function mfa(code){await act(async()=>{await props.mfa.onSubmit(code);});}
        export async function passkey(){await act(async()=>{await props.onPasskey('b');});}
        export async function invite(){await act(async()=>{await props.onAcceptInvite({username:'b',displayName:'b',password:'made-up-password',diaryEnabled:false});});}
        export const notice=()=>props?.notice;
        export async function settle(){await act(async()=>{await new Promise(r=>setTimeout(r,10));});}
        export async function close(){await act(async()=>root.unmount());}`,
      resolveDir: path.resolve(__dirname, '../..'), loader: 'tsx',
    },
    jsx: 'automatic', bundle: true, write: false, format: 'iife', globalName: 'SessionFixture', platform: 'browser',
    loader: { '.css': 'empty' }, define: { 'process.env.NODE_ENV': '"test"', 'import.meta.glob': 'Object' /* vite's; the logo's drawings are not needed here */ }, logLevel: 'silent',
  });
  const code = (await bundle).outputFiles[0].text;
  const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: `http://localhost/${search}`, runScripts: 'outside-only', pretendToBeVisual: true, virtualConsole: new VirtualConsole() });
  const w = dom.window;
  w.IS_REACT_ACT_ENVIRONMENT = true;
  w.MessageChannel = class { constructor() { this.port1 = { onmessage: null }; this.port2 = { postMessage: () => w.setTimeout(() => this.port1.onmessage?.(), 0) }; } };
  for (const key of ['Headers', 'Response', 'TextEncoder', 'TextDecoder', 'ReadableStream']) w[key] = globalThis[key];
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  w.indexedDB = undefined;
  const requests = [];
  const answer = (method, url, init) => {
    const now = typeof probe === 'function' ? probe() : probe;
    if (method === 'GET' && url === '/api/auth/session') return now === 401 ? { status: 401, body: { error: 'Not signed in.' } } : { status: 200, body: { user: now } };
    if (method === 'POST' && url === '/api/auth/login/password') return login ?? { status: 401, body: { error: 'Invalid username or password.' } };
    if (more[url]) return typeof more[url] === 'function' ? more[url](init, w) : more[url];
    throw Error(`unexpected synthetic ${method} ${url}`);
  };
  w.fetch = async (input, init = {}) => {
    const url = String(input), method = (init.method || 'GET').toUpperCase();
    requests.push({ url, method, marker: w.localStorage.getItem(MARKER) });
    const { status, body } = answer(method, url, init);
    return new w.Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
  };
  w.eval(code);
  t.after(async () => { await w.SessionFixture.close(); w.close(); });
  return { w, requests, render: w.SessionFixture.render, submit: w.SessionFixture.submit, settle: w.SessionFixture.settle };
}

const appShown = (w) => w.document.getElementById('app') !== null;
const signInText = (w) => w.document.getElementById('signin')?.textContent ?? null;

test('a sign-in marks the tab as signing in before the credential goes out, and binds the tab to the new account', async (t) => {
  const fx = await mount(t, { probe: 401, login: { status: 200, body: { user: B } } });
  await fx.render();
  assert.equal(appShown(fx.w), false, 'the app must not show before a sign-in');
  await fx.submit(B.username, 'synthetic-password');
  const login = fx.requests.find((r) => r.url === '/api/auth/login/password');
  assert.ok(login, 'the sign-in request was not sent');
  assert.ok(String(login.marker).startsWith('signing-in:'), `other tabs were not told a sign-in is in flight (marker: ${login.marker})`);
  assert.equal(appShown(fx.w), true, 'the app did not open after a successful sign-in');
  assert.equal(fx.w.localStorage.getItem(MARKER), B.id, 'the tab is not bound to the account it signed in as');
});

test('a refused sign-in restores the marker the tab had before it', async (t) => {
  const fx = await mount(t, { probe: 401 });
  await fx.render();
  fx.w.localStorage.setItem(MARKER, A.id);
  await fx.submit(A.username, 'wrong-password');
  assert.equal(fx.w.localStorage.getItem(MARKER), A.id, 'a refused sign-in left the signing-in marker behind');
  assert.equal(appShown(fx.w), false);
  assert.ok(signInText(fx.w), 'the sign-in screen did not show the refusal');
});

test('an account change in another tab unmounts the v2 app', async (t) => {
  const fx = await mount(t, { probe: A });
  await fx.render();
  assert.equal(appShown(fx.w), true, 'the signed-in app should show');
  assert.equal(fx.w.localStorage.getItem(MARKER), A.id, 'the tab did not bind to its account on load');
  fx.w.localStorage.setItem(MARKER, B.id);
  fx.w.dispatchEvent(new fx.w.StorageEvent('storage', { key: MARKER, newValue: B.id }));
  await fx.settle();
  assert.equal(appShown(fx.w), false, 'the app stayed on screen after another tab signed in as someone else');
});

test('a dropped session drops the cached preferences of the account it belonged to', async (t) => {
  const fx = await mount(t, { probe: A });
  await fx.render();
  fx.w.localStorage.setItem(PREFS, CACHED_PREFS);
  fx.w.dispatchEvent(new fx.w.Event('noevia:unauthorized'));
  assert.equal(fx.w.localStorage.getItem(PREFS), null, 'the previous account preferences survived a dropped session');
});

test('signing in as someone else does not keep the previous account cached preferences', async (t) => {
  const fx = await mount(t, { probe: 401, login: { status: 200, body: { user: B } } });
  await fx.render();
  fx.w.localStorage.setItem(PREFS, CACHED_PREFS);
  await fx.submit(B.username, 'synthetic-password');
  assert.equal(appShown(fx.w), true);
  assert.equal(fx.w.localStorage.getItem(PREFS), null, 'the previous account preferences survived a sign-in as someone else');
});

// #4869, Security Dec 26: unsaved words of the Diary's conversation wait behind the sign-in page for the same account only. Made-up text.
const WAITS = 'noevia.v2.diary.outbox:synthetic-user-a:2026-12-26', TYPED = 'noevia.v2.diary.talk:synthetic-user-a:2026-12-26';
const KEPT = JSON.stringify([{ id: 'x', words: 'A made-up secret.', state: 'unsaved', code: 'signedOut' }]);
for (const [who, stays] of [[A, true], [B, false]]) test(`the session ends by itself with unsaved Diary words, then ${stays ? 'the same account' : 'another account'} signs in: ${stays ? 'they are there' : 'gone before anything is drawn'}`, async (t) => {
  const fx = await mount(t, { probe: A, login: { status: 200, body: { user: who } } });
  const { w } = fx, seen = [];
  await w.SessionFixture.render();
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  w.dispatchEvent(new w.Event('noevia:unauthorized')); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('signin'), 'straight to the sign-in page');
  assert.equal(w.sessionStorage.getItem(WAITS), KEPT);
  assert.ok(!JSON.stringify({ ...w.localStorage }).includes('made-up secret'));
  assert.ok(!w.document.body.textContent.includes('secret') && !w.document.body.textContent.includes('Half typed'), 'nothing of them is shown');
  assert.match(w.SessionFixture.notice() ?? '', /waiting in this tab/);
  const leaving = new w.Event('beforeunload', { cancelable: true }); w.dispatchEvent(leaving); assert.ok(leaving.defaultPrevented, 'closing the tab asks');
  new w.MutationObserver(() => { if (w.document.getElementById('app')) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true });
  await w.SessionFixture.submit('x', 'y'); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('app'));
  assert.deepEqual(seen.slice(0, 2), stays ? [KEPT, 'Half typed.'] : [null, null]);
});
test('a reload behind the sign-in page: the session itself comes back as another account, and the words are gone before anything is drawn', async (t) => {
  const fx = await mount(t, { probe: A });
  const { w } = fx;
  w.sessionStorage.setItem(WAITS.replace('user-a', 'user-b'), KEPT); w.sessionStorage.setItem(WAITS, KEPT);
  const seen = [];
  new w.MutationObserver(() => { if (w.document.getElementById('app')) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(WAITS.replace('user-a', 'user-b'))); }).observe(w.document.body, { childList: true, subtree: true });
  await w.SessionFixture.render(); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('app'));
  assert.deepEqual(seen.slice(0, 2), [KEPT, null], 'only the words of the account that is there');
});

// The third reading's probe, and every other way in.
test('S2 words of A wait; the tab is opened again with a link while B is signed in: B is offered nothing of A', async (t) => {
  const fx = await mount(t, { probe: B, search: '?invite=made-up' }); const { w } = fx; w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  let copied = ''; Object.defineProperty(w.navigator, 'clipboard', { value: { writeText: async (x) => { copied = x; } }, configurable: true });
  await w.SessionFixture.render(); await w.SessionFixture.settle(); const b = [...w.document.querySelectorAll('button')]; assert.ok(b.length >= 2, w.document.body.textContent);
  b.find((x) => /sign out/i.test(x.textContent)).click(); await new Promise((r) => setTimeout(r, 400));
  [...w.document.querySelectorAll('[role=alertdialog] button')].find((x) => x.textContent === 'Copy')?.click(); await new Promise((r) => setTimeout(r, 50));
  assert.equal(copied, '', "B GETS A'S WORDS");
});
for (const way of ['?invite=made-up', '?recovery=made-up', '']) test(`words of A wait and the tab opens as B (${way || 'no link'}): gone before anything is drawn`, async (t) => {
  const fx = await mount(t, { probe: B, search: way }); const { w } = fx, seen = [];
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  // The first thing drawn after "checking" that knows who is signed in.
  new w.MutationObserver(() => { if (w.document.getElementById('app') || /Synthetic B/.test(w.document.body.textContent)) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true, characterData: true });
  await w.SessionFixture.render(); await w.SessionFixture.settle();
  assert.ok(seen.length >= 2, w.document.body.textContent.slice(0, 200)); assert.deepEqual([...new Set(seen)], [null]);
});
for (const [way, act] of [['the code step', async (w) => { await w.SessionFixture.submit('x', 'y'); await w.SessionFixture.mfa('123456'); }], ['an invitation', async (w) => { await w.SessionFixture.invite(); }]]) test(`words of A wait behind the sign-in page and B comes in by ${way}: gone before anything is drawn`, async (t) => {
  const fx = await mount(t, { probe: 401, search: way === 'an invitation' ? '?invite=made-up' : '', login: way === 'the code step' ? { status: 200, body: { mfaRequired: true, mfaToken: 'made-up' } } : null, more: { '/api/auth/login/mfa': { status: 200, body: { user: B } }, '/api/auth/mfa/login': { status: 200, body: { user: B } }, '/api/auth/invitations/accept': { status: 200, body: { user: B } } } }); const { w } = fx, seen = [];
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  new w.MutationObserver(() => { if (w.document.getElementById('app')) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true });
  await w.SessionFixture.render(); await w.SessionFixture.settle(); await act(w); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('app'), fx.requests.map((r) => r.url).join()); assert.deepEqual([...new Set(seen)], [null]);
});
test('signed out by hand in another tab: this one goes to the sign-in page, says only that words wait, and the same account finds them', async (t) => {
  const first = await mount(t, { probe: A }); await first.w.SessionFixture.render(); const { w } = first;
  w.sessionStorage.setItem(WAITS, KEPT); w.localStorage.removeItem(MARKER); w.dispatchEvent(new w.StorageEvent('storage', { key: MARKER })); await w.SessionFixture.settle();
  assert.equal(w.document.getElementById('app'), null); assert.ok(!w.document.body.textContent.includes('secret')); assert.equal(w.sessionStorage.getItem(WAITS), KEPT);
  // jsdom doesn't reload: what the reloaded page finds is the tab's storage and no session.
  const second = await mount(t, { probe: 401, login: { status: 200, body: { user: A } } }); second.w.sessionStorage.setItem(WAITS, KEPT);
  await second.w.SessionFixture.render(); await second.w.SessionFixture.settle();
  assert.match(second.w.SessionFixture.notice() ?? '', /waiting in this tab/); assert.ok(!second.w.document.body.textContent.includes('secret'));
  await second.w.SessionFixture.submit('x', 'y'); assert.equal(second.w.sessionStorage.getItem(WAITS), KEPT);
});

// Security, Dec 26: another account signs in anywhere in this browser, by whatever way in, and A's words are gone in every tab.
const elsewhere = async (w, writes) => { for (const [k, v] of writes) { if (v === null) w.localStorage.removeItem(k); else w.localStorage.setItem(k, v); w.dispatchEvent(new w.StorageEvent('storage', { key: k })); await w.SessionFixture.settle(); } };
const LAST = 'noevia:last-account';
test('a tab on the sign-in page: B signs in in another tab, and the words and the sentence about them go', async (t) => {
  const { w } = await mount(t, { probe: A }); await w.SessionFixture.render();
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  w.dispatchEvent(new w.Event('noevia:unauthorized')); await w.SessionFixture.settle();
  await elsewhere(w, [[MARKER, `signing-in:${Date.now()}:x:`]]); assert.equal(w.sessionStorage.getItem(WAITS), KEPT, 'nobody knows yet who it is');
  await elsewhere(w, [[MARKER, A.id]]); assert.equal(w.sessionStorage.getItem(WAITS), KEPT, 'the same account in another tab');
  await elsewhere(w, [[MARKER, null]]); assert.equal(w.sessionStorage.getItem(WAITS), KEPT, 'and its sign-out by hand there');
  assert.match(w.SessionFixture.notice(), /waiting in this tab/);
  await elsewhere(w, [[MARKER, B.id]]);
  assert.equal(w.sessionStorage.getItem(WAITS), null); assert.equal(w.sessionStorage.getItem(TYPED), null); assert.equal(w.SessionFixture.notice(), undefined);
});
test('a tab that shows A: B signs in in another tab, and the words are gone before the page changes, also when the reload is declined', async (t) => {
  const { w } = await mount(t, { probe: A }); await w.SessionFixture.render();
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.'); const seen = [];
  new w.MutationObserver(() => { seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true });
  await elsewhere(w, [[MARKER, B.id]]);
  assert.equal(w.document.getElementById('app'), null); assert.ok(seen.length); assert.deepEqual([...new Set(seen)], [null]);
});
for (const wakes of ['wakes up', 'is loaded again']) test(`a tab slept while B came and went; it ${wakes}: the words of A are gone`, async (t) => {
  const { w } = await mount(t, { probe: wakes === 'wakes up' ? A : 401 });
  if (wakes === 'wakes up') { await w.SessionFixture.render(); w.sessionStorage.setItem(WAITS, KEPT); w.dispatchEvent(new w.Event('noevia:unauthorized')); await w.SessionFixture.settle(); assert.equal(w.sessionStorage.getItem(WAITS), KEPT); } else w.sessionStorage.setItem(WAITS, KEPT);
  w.localStorage.setItem(LAST, B.id); w.localStorage.removeItem(MARKER);
  if (wakes === 'wakes up') { w.dispatchEvent(new w.Event('focus')); await w.SessionFixture.settle(); } else await w.SessionFixture.render();
  await w.SessionFixture.settle(); assert.ok(w.document.getElementById('signin'));
  assert.equal(w.sessionStorage.getItem(WAITS), null); assert.equal(w.SessionFixture.notice(), undefined);
});
test('every sign-in says who it was, for the tabs that sleep', async (t) => {
  const { w } = await mount(t, { probe: 401, login: { status: 200, body: { user: B } } }); w.localStorage.setItem(LAST, A.id);
  await w.SessionFixture.render(); await w.SessionFixture.submit('x', 'y'); assert.equal(w.localStorage.getItem(LAST), B.id);
});

test('words of A wait behind the sign-in page and B comes in with a passkey: gone before anything is drawn', async (t) => {
  let who = 401; const seen = [], b64 = 'bWFkZS11cA';
  const fx = await mount(t, { probe: () => who, more: { '/api/auth/login/passkey/options': { status: 200, body: { options: { challenge: b64, rpId: 'localhost', allowCredentials: [], userVerification: 'required' }, challengeToken: 'made-up' } }, '/api/auth/login/passkey/verify': { status: 200, body: { ok: true } } } }); const { w } = fx;
  // The browser's own part: a made-up passkey, answered at once.
  const bytes = () => new w.Uint8Array([1, 2, 3]).buffer;
  w.PublicKeyCredential = class {};
  Object.defineProperty(w.navigator, 'credentials', { configurable: true, value: { get: async () => { who = B; return { id: b64, rawId: bytes(), type: 'public-key', response: { authenticatorData: bytes(), clientDataJSON: bytes(), signature: bytes(), userHandle: null }, getClientExtensionResults: () => ({}) }; } } });
  w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.');
  new w.MutationObserver(() => { if (w.document.getElementById('app')) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true });
  await w.SessionFixture.render(); await w.SessionFixture.settle(); assert.equal(w.sessionStorage.getItem(WAITS), KEPT);
  await w.SessionFixture.passkey(); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('app'), w.document.body.textContent + fx.requests.map((r) => r.url).join());
  assert.ok(fx.requests.some((r) => r.url === '/api/auth/login/passkey/verify')); assert.deepEqual([...new Set(seen)], [null]);
});

// The seventh reading's probes. U1 presses the button's own way, which is no longer the one of an ended session.
test('U1 after "Sign in again" somebody else reloads the sign-in page: not in the account without a sign-in', async (t) => {
  const one = await mount(t, { probe: A }); await one.w.SessionFixture.render(); one.w.sessionStorage.setItem(WAITS, KEPT); one.w.dispatchEvent(new one.w.Event('noevia:sign-in-again')); await one.w.SessionFixture.settle();
  const said = one.w.document.getElementById('signin').textContent; assert.ok(!one.requests.some((r) => /logout/.test(r.url)), 'nothing told the server');
  assert.match(said, /still signed in in this browser/); assert.match(one.w.SessionFixture.notice() ?? '', /waiting in this tab/);
  const two = await mount(t, { probe: A }); two.w.sessionStorage.setItem(WAITS, KEPT); await two.w.SessionFixture.render(); await two.w.SessionFixture.settle(); // the server still knows the session
  assert.ok(!(two.w.document.getElementById('app') && /ended/i.test(said)), `SAID "${said}", AND A RELOAD OPENS THE ACCOUNT, words there: ${two.w.sessionStorage.getItem(WAITS) !== null}`);
});
test('U2 after "Sign in again" another account signs in: nothing of his is there or sent', async (t) => {
  const fx = await mount(t, { probe: A, login: { status: 200, body: { user: B } } }); const { w } = fx, seen = []; await w.SessionFixture.render(); w.sessionStorage.setItem(WAITS, KEPT); w.sessionStorage.setItem(TYPED, 'Half typed.'); w.dispatchEvent(new w.Event('noevia:sign-in-again')); await w.SessionFixture.settle();
  assert.ok(!w.document.body.textContent.includes('secret')); new w.MutationObserver(() => { if (w.document.getElementById('app')) seen.push(w.sessionStorage.getItem(WAITS), w.sessionStorage.getItem(TYPED)); }).observe(w.document.body, { childList: true, subtree: true });
  await w.SessionFixture.submit('b', 'x'); await w.SessionFixture.settle(); assert.deepEqual([...new Set(seen)], [null]); assert.ok(!fx.requests.some((r) => /chat|diary/.test(r.url)));
});
test('a session that really ended is still called ended', async (t) => {
  const { w } = await mount(t, { probe: A }); await w.SessionFixture.render(); w.dispatchEvent(new w.Event('noevia:unauthorized')); await w.SessionFixture.settle();
  assert.match(w.document.getElementById('signin').textContent, /session ended/i);
});

test('after "Sign in again" and a new sign-in he has a token the server takes, and can really sign out', async (t) => {
  const token = (c) => c.repeat(43); let good = token('g'), signedIn = true; const out = [];
  const guarded = (body) => (init) => (new Headers(init.headers).get('X-CSRF-Token') === good ? { status: 200, body } : { status: 403, body: { error: 'invalid CSRF token' } });
  const fx = await mount(t, { probe: () => (signedIn ? A : 401), more: {
    '/api/auth/logout': (init) => { const said = guarded({ ok: true })(init); out.push(said.status); if (said.status === 200) signedIn = false; return said; },
  }, login: { status: 200, body: { user: A } } });
  const { w } = fx; w.document.cookie = `cowork_csrf=${token('x')}`; // not the session's any more
  await w.SessionFixture.render(); assert.ok(await w.SessionFixture.signOut(), 'with the wrong token the server refuses the sign-out'); assert.ok(appShown(w)); assert.deepEqual(out, [403]);
  w.sessionStorage.setItem(WAITS, KEPT);
  w.dispatchEvent(new w.Event('noevia:sign-in-again')); await w.SessionFixture.settle();
  assert.ok(w.document.getElementById('signin')); assert.ok(!w.document.body.textContent.includes('secret'), 'nothing of his on the sign-in page');
  good = token('n'); w.document.cookie = `cowork_csrf=${good}`; // what the server sets with a sign-in
  await w.SessionFixture.submit('a', 'x'); assert.ok(appShown(w)); w.sessionStorage.clear();
  assert.equal(await w.SessionFixture.signOut(), null); assert.deepEqual(out, [403, 200]); assert.equal(signedIn, false); assert.ok(w.document.getElementById('signin'));
});
