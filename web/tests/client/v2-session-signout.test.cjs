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
        export const beginSignOut=()=>session.signOut().then(()=>null,(e)=>String(e&&e.message||e));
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

// Unsaved Diary words (#4869): a sign-out by hand asks before it, and nothing of them is left or shown afterwards. Made-up text.
const DIARY = { outbox: ['noevia.v2.diary.outbox:synthetic-user-a:2026-12-26', JSON.stringify([{ id: 'x', words: 'Not saved yet.', state: 'unsaved', code: 'offline' }, { id: 'y', words: 'Safe already.', state: 'saved' }])],
  typed: ['noevia.v2.diary.talk:synthetic-user-a:2026-12-25', 'Only typed.'], page: ['noevia.v2.diary.draft:synthetic-user-a:2026-12-24', JSON.stringify({ text: 'A page.', version: null })] };
const later = (ms = 40) => new Promise((r) => setTimeout(r, ms));
async function asked(t) {
  const fx = await mount(t, { logout: [] });
  await fx.render();
  for (const [k, v] of Object.values(DIARY)) fx.w.sessionStorage.setItem(k, v);
  const going = fx.boxes.beginSignOut(); await later(300);
  const q = (sel) => fx.w.document.querySelector(sel), button = (text) => [...fx.w.document.querySelectorAll('[role=alertdialog] button')].find((b) => b.textContent === text);
  assert.ok(q('[role=alertdialog]'), 'he is asked');
  assert.equal(fx.logouts.length, 0, 'before anything is sent');
  return { ...fx, going, q, button };
}
test('unsaved Diary words: Stay keeps him signed in and the words where they are', async (t) => {
  const fx = await asked(t);
  fx.button('Stay').click(); assert.equal(await fx.going, null, 'staying is no failure'); await later();
  assert.equal(fx.logouts.length, 0); assert.ok(appShown(fx.w)); assert.equal(fx.q('[role=alertdialog]'), null);
  for (const [k, v] of Object.values(DIARY)) assert.equal(fx.w.sessionStorage.getItem(k), v);
});
test('unsaved Diary words: copied, and signed out anyway; nothing of them is left or shown', async (t) => {
  const fx = await asked(t);
  fx.button('Copy').click(); await later(); assert.match(fx.q('[role=alertdialog]').textContent, /couldn.t be copied/);
  let copied = ''; Object.defineProperty(fx.w.navigator, 'clipboard', { value: { writeText: async (x) => { copied = x; } }, configurable: true });
  fx.button('Copy').click(); await later(); assert.match(fx.q('[role=alertdialog]').textContent, /Copied\./);
  assert.equal(copied, 'Only typed.\n\nNot saved yet.\n\nA page.');
  fx.button('Sign out anyway').click(); await fx.going; await later();
  assert.equal(fx.logouts.length, 1); assert.ok(fx.q('#signin'));
  assert.deepEqual(Object.keys({ ...fx.w.sessionStorage }).filter((k) => /diary/.test(k)), [], 'the tab he signs out in keeps none of them');
  assert.ok(!/Only typed|Not saved yet|A page/.test(fx.w.document.body.textContent + JSON.stringify({ ...fx.w.sessionStorage }) + JSON.stringify({ ...fx.w.localStorage })));
});
test('unsaved Diary words that get saved while he is asked are no longer called unsaved', async (t) => {
  const fx = await asked(t);
  for (const [k] of Object.values(DIARY)) fx.w.sessionStorage.removeItem(k);
  await later(700); assert.match(fx.q('[role=alertdialog]').textContent, /saved now/); assert.equal(fx.button('Copy'), undefined);
  fx.button('Stay').click(); await fx.going;
});
test('nothing unsaved: signed out without a question', async (t) => {
  const fx = await mount(t, { logout: [] }); await fx.render();
  fx.w.sessionStorage.setItem(DIARY.outbox[0], JSON.stringify([{ id: 'y', words: 'Safe already.', state: 'queued' }]));
  await fx.signOut(); assert.equal(fx.logouts.length, 1); assert.ok(fx.w.document.querySelector('#signin'));
});

// The third reading's probe.
test('S1 he is being asked, walks away, and the session ends by itself: his words cannot be copied from the sign-in page', async (t) => {
  const fx = await asked(t); let copied = ''; Object.defineProperty(fx.w.navigator, 'clipboard', { value: { writeText: async (x) => { copied = x; } }, configurable: true });
  fx.w.dispatchEvent(new fx.w.Event('noevia:unauthorized')); await later(400); assert.ok(fx.q('#signin'), 'the sign-in page');
  fx.button('Copy')?.click(); await later(); assert.equal(copied, '', 'ONE TAP ON THE SIGN-IN PAGE COPIES HIS WORDS');
});
test('another tab signs in as somebody else while he is asked: the question goes with the page', async (t) => {
  const fx = await asked(t);
  fx.w.localStorage.setItem(MARKER, 'synthetic-user-b'); fx.w.dispatchEvent(new fx.w.StorageEvent('storage', { key: MARKER })); await later(300);
  assert.equal(fx.q('[role=alertdialog]'), null); assert.equal(await fx.going, null); assert.equal(fx.logouts.length, 0, 'and nobody is signed out by it');
});
