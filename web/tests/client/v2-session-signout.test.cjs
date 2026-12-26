'use strict';
// v2 sign-out (src/v2/data/session.tsx): the sign-in screen only replaces the app once the server has
// ended the session. A failed logout keeps the signed-in app on screen so the person can retry, and the
// tab's account state is only released after logout succeeds (api.ts logout clears it on success).
// Rendered through the real SessionGate in an isolated jsdom realm with a synthetic account only.
const nodeTest = require('node:test');
const test = (name, fn) => nodeTest(name, { timeout: 20000 }, fn);
const assert = require('node:assert/strict');
const path = require('node:path');
const { JSDOM, VirtualConsole } = require('jsdom');
const { build } = require('esbuild');

const MARKER = 'noevia:session-account';
const A = { id: 'synthetic-user-a', username: 'synthetic-a', displayName: 'Synthetic A', role: 'member', disabled: false, diaryEnabled: false, onboarded: true };

let bundle;
async function mount(t, { logout }) {
  bundle ??= build({
    stdin: {
      contents: `import {act} from 'react'; import {createRoot} from 'react-dom/client'; import {SessionGate, useSession} from './src/v2/data/session'; export {keepDraft, unsavedDraft} from './src/v2/data/unsaved-boxes';
        const root=createRoot(document.getElementById('root'));
        let props=null, session=null;
        function Probe(){ session=useSession(); return <div id="app">app</div>; }
        export async function render(){await act(async()=>{root.render(<SessionGate signIn={(p)=>{props=p; return <div id="signin">{p.error ?? ''}</div>;}}><Probe/></SessionGate>);await new Promise(r=>setTimeout(r,0));});}
        export async function signOut(){let failure=null;await act(async()=>{try{await session.signOut();}catch(e){failure=String(e&&e.message||e);}});return failure;}
        export async function close(){await act(async()=>root.unmount());}`,
      resolveDir: path.resolve(__dirname, '../..'), loader: 'tsx',
    },
    jsx: 'automatic', bundle: true, write: false, format: 'iife', globalName: 'SignOutFixture', platform: 'browser',
    loader: { '.css': 'empty' }, define: { 'process.env.NODE_ENV': '"test"', 'import.meta.glob': 'Object' /* vite's; the logo's drawings are not needed here */ }, logLevel: 'silent',
  });
  const code = (await bundle).outputFiles[0].text;
  const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'http://localhost/', runScripts: 'outside-only', pretendToBeVisual: true, virtualConsole: new VirtualConsole() });
  const w = dom.window;
  w.IS_REACT_ACT_ENVIRONMENT = true;
  w.MessageChannel = class { constructor() { this.port1 = { onmessage: null }; this.port2 = { postMessage: () => w.setTimeout(() => this.port1.onmessage?.(), 0) }; } };
  for (const key of ['Headers', 'Response', 'TextEncoder', 'TextDecoder', 'ReadableStream']) w[key] = globalThis[key];
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  w.indexedDB = undefined;
  // The signed-in account: the probe finds it, and each logout attempt gets the next answer from `logout`.
  const logouts = [];
  w.fetch = async (input, init = {}) => {
    const url = String(input), method = (init.method || 'GET').toUpperCase();
    let answer;
    if (method === 'GET' && url === '/api/auth/session') answer = { status: 200, body: { user: A } };
    else if (method === 'POST' && url === '/api/auth/logout') {
      logouts.push(w.localStorage.getItem(MARKER));
      answer = logout.shift() ?? { status: 200, body: { ok: true } };
    } else throw Error(`unexpected synthetic ${method} ${url}`);
    return new w.Response(JSON.stringify(answer.body), { status: answer.status, headers: { 'content-type': 'application/json' } });
  };
  w.eval(code);
  t.after(async () => { await w.SignOutFixture.close(); w.close(); });
  return { w, logouts, boxes: w.SignOutFixture, render: w.SignOutFixture.render, signOut: w.SignOutFixture.signOut };
}

const appShown = (w) => w.document.getElementById('app') !== null;

test('a failed logout keeps the signed-in app on screen so the person can retry', async (t) => {
  const fx = await mount(t, { logout: [{ status: 503, body: { error: 'Try again.' } }] });
  await fx.render();
  assert.equal(appShown(fx.w), true, 'the signed-in app should show before sign-out');
  const failure = await fx.signOut();
  assert.ok(failure, 'a failed logout should be reported to the caller');
  assert.equal(appShown(fx.w), true, 'the sign-in screen replaced the app while the server session was still live');
  assert.equal(fx.w.localStorage.getItem(MARKER), A.id, 'the tab released its account although the logout failed');
});

test('after a failed logout a retry signs out and releases the tab account', async (t) => {
  const fx = await mount(t, { logout: [{ status: 503, body: { error: 'Try again.' } }] });
  await fx.render();
  assert.ok(await fx.signOut(), 'the first logout should fail');
  assert.equal(await fx.signOut(), null, 'the retry should succeed');
  assert.equal(appShown(fx.w), false, 'the app stayed on screen after a successful sign-out');
  assert.notEqual(fx.w.localStorage.getItem(MARKER), A.id, 'the tab still holds the signed-out account');
  assert.equal(fx.logouts.length, 2, 'the retry did not reach the server');
});

test('a successful logout signs out without an error', async (t) => {
  const fx = await mount(t, { logout: [] });
  await fx.render();
  assert.equal(await fx.signOut(), null);
  assert.equal(appShown(fx.w), false, 'the app stayed on screen after a successful sign-out');
});

test('unsaved words of a project’s boxes stay when a logout fails, and go with the sign-out', async (t) => {
  const fx = await mount(t, { logout: [{ status: 503, body: { error: 'Try again.' } }] });
  await fx.render();
  fx.boxes.keepDraft(A.id, 'p1', 'memory', { draft: 'Private', base: [], error: null });
  assert.ok(await fx.signOut(), 'the first logout should fail');
  assert.equal(fx.boxes.unsavedDraft(A.id, 'p1', 'memory')?.draft, 'Private');
  assert.equal(await fx.signOut(), null);
  assert.equal(fx.boxes.unsavedDraft(A.id, 'p1', 'memory'), undefined);
});

// Words of the Diary's conversation that were not saved: the sign-in page never covers them without a word (#4869). Made-up text.
const OUTBOX = 'noevia.v2.diary.outbox:synthetic-user-a:2026-12-26', TYPED = 'noevia.v2.diary.talk:synthetic-user-a:2026-12-25';
const later = (ms = 30) => new Promise((r) => setTimeout(r, ms));
for (const how of ['the session ends', 'signing out by hand']) test(`unsaved words of the Diary when ${how}: told before the sign-in page, hidden until asked for, gone from the device`, async (t) => {
  const fx = await mount(t, { logout: [] });
  await fx.render();
  const { w } = fx, q = (sel) => w.document.querySelector(sel);
  w.sessionStorage.setItem(OUTBOX, JSON.stringify([{ id: 'x', words: 'Not saved yet, line one.\n\nline two', state: 'unsaved', code: 'offline' }, { id: 'y', words: 'Safe already.', state: 'saved' }]));
  w.sessionStorage.setItem(TYPED, 'Only typed.');
  if (how === 'the session ends') { w.dispatchEvent(new w.Event('noevia:unauthorized')); await later(); } else await fx.signOut();
  await later();
  assert.equal(q('#signin'), null, 'the sign-in page waits');
  assert.equal(appShown(w), false);
  assert.match(w.document.body.textContent, /only on this page/);
  assert.ok(!w.document.body.textContent.includes('line one'), 'not shown to whoever sits there');
  assert.equal(w.sessionStorage.getItem(OUTBOX), null); assert.equal(w.sessionStorage.getItem(TYPED), null);
  const leaving = new w.Event('beforeunload', { cancelable: true }); w.dispatchEvent(leaving); assert.ok(leaving.defaultPrevented);
  q('[data-words-show]').click(); await later();
  assert.deepEqual([...w.document.querySelectorAll('[data-words-left] p')].map((p) => p.textContent), ['Only typed.', 'Not saved yet, line one.\n\nline two']);
  // A copy that failed is never called one; one that worked is.
  q('[data-words-copy]').click(); await later();
  assert.match(w.document.body.textContent, /couldn.t be copied/);
  let copied = ''; Object.defineProperty(w.navigator, 'clipboard', { value: { writeText: async (x) => { copied = x; } }, configurable: true });
  q('[data-words-copy]').click(); await later();
  assert.equal(copied, 'Only typed.\n\nNot saved yet, line one.\n\nline two');
  assert.match(w.document.body.textContent, /Copied\./);
  w.dispatchEvent(new w.Event('noevia:unauthorized')); await later();
  assert.equal(q('#signin'), null, 'another 401 does not take them away');
  q('[data-words-leave]').click(); await later();
  assert.ok(q('#signin'));
});

test('nothing unsaved in the Diary: straight to the sign-in page', async (t) => {
  const fx = await mount(t, { logout: [] });
  await fx.render();
  fx.w.sessionStorage.setItem(OUTBOX, JSON.stringify([{ id: 'y', words: 'Safe already.', state: 'saved' }]));
  fx.w.dispatchEvent(new fx.w.Event('noevia:unauthorized')); await later();
  assert.ok(fx.w.document.querySelector('#signin'));
});
