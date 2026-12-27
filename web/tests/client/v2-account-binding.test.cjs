'use strict';
// Review A1/A2 (#1643, #791): a v2 tab is bound to the account it was signed in as. When another tab of the same browser signs in as
// someone else, this tab sends nothing, shows the "Account changed" screen, and a draft of the old account never reaches the new one.
// Signing out or losing the session removes the Diary and Space page drafts of the account from the device.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const USER = { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true, onboarded: true };
const MARKER = 'noevia:session-account';

function world(over = {}) {
  const st = { signedIn: true, user: { ...USER }, ...over };
  const handler = (rel, method) => {
    if (rel === '/api/setup/status') return { configured: true, publicOrigin: '' };
    if (rel === '/api/auth/session') return st.signedIn ? { user: st.user } : json({ error: 'not signed in' }, 401);
    if (rel === '/api/auth/login/password' && method === 'POST') { st.signedIn = true; return { user: st.user }; }
    if (rel === '/api/auth/logout') { st.signedIn = false; return { ok: true }; }
    return undefined;
  };
  return { st, handler };
}

async function mountGate(d) {
  const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
  const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
  const h = d.React.createElement;
  await d.mount(h(SessionGate, { signIn: (p) => h(SignIn, p) }, h('p', { id: 'app' }, 'APP')));
  await d.settle();
}
const release = async (d) => { (await d.ssr('/src/shared/account-session.ts')).releaseTabAccount(); };

test('a session restored on load binds the tab: the shared marker names the account', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await release(d);
    await mountGate(d);
    assert.ok(d.q('#app'));
    assert.equal(d.w.localStorage.getItem(MARKER), 'u1');
    await release(d);
  });
});

test('a password sign-in binds the tab to that account', async () => {
  const { st, handler } = world({ signedIn: false });
  await withDom(server, { handler }, async (d) => {
    await release(d);
    await mountGate(d);
    const type = async () => {
      await d.setValue(d.qa('input').find((i) => i.autocomplete.includes('username')), 'sam');
      await d.setValue(d.qa('input').find((i) => i.autocomplete === 'current-password'), 'a long enough password');
      await d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
      await d.settle();
    };
    await type();
    assert.ok(d.q('#app'));
    assert.equal(d.w.localStorage.getItem(MARKER), 'u1');
    assert.equal(st.signedIn, true);
    await release(d);
  });
});

test('another account signing in elsewhere: this tab refuses to write, and shows the reload screen', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await release(d);
    await mountGate(d);
    assert.ok(d.q('#app'));
    // Another tab signs in as someone else: the shared marker now names them.
    d.w.localStorage.setItem(MARKER, 'u2');
    const { apiFetch, AccountChangedError } = await d.ssr('/src/shared/api.ts');
    const before = d.requests.length;
    await assert.rejects(() => apiFetch('/api/diary/entry', { method: 'PUT', body: '{}' }), (e) => e instanceof AccountChangedError);
    assert.equal(d.requests.length, before, 'no request left this tab');
    await d.settle();
    assert.equal(d.q('#app'), null, 'the old account is no longer on screen');
    // jsdom cannot navigate, so the automatic reload does not happen (as with a declined prompt): after the grace period the tab says why it is empty.
    await d.act(async () => { await new Promise((r) => setTimeout(r, 2700)); });
    assert.match(d.text(), /This tab belongs to another account/);
    assert.ok(d.qa('button').some((b) => b.textContent.trim() === 'Reload'));
    await release(d);
  });
});

test('signing out removes the Diary day and file drafts and the Space page drafts of this device', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await release(d);
    d.w.sessionStorage.setItem('noevia.v2.diary.draft:u1:2026-11-30', '{"text":"x"}');
    d.w.sessionStorage.setItem('noevia.v2.diary.filedraft:u1:notes/a.md', '{"text":"y","version":null}');
    d.w.sessionStorage.setItem('unrelated', 'keep');
    d.w.localStorage.setItem('noevia:space-page-draft:s1:p1', '{"text":"z"}');
    const { clearDeviceState } = await d.ssr('/src/shared/account-device-state.ts');
    clearDeviceState();
    assert.equal(d.w.sessionStorage.getItem('noevia.v2.diary.draft:u1:2026-11-30'), null);
    assert.equal(d.w.sessionStorage.getItem('noevia.v2.diary.filedraft:u1:notes/a.md'), null);
    assert.equal(d.w.localStorage.getItem('noevia:space-page-draft:s1:p1'), null);
    assert.equal(d.w.sessionStorage.getItem('unrelated'), 'keep');
  });
});

test('a session that ends (401) clears the device state, but unsaved Diary words wait in this tab for the same account (#4869); the sign-in screen', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await release(d);
    await mountGate(d);
    d.w.sessionStorage.setItem('noevia.v2.diary.draft:u1:2026-11-30', '{"text":"x"}');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('noevia:unauthorized')); });
    await d.settle();
    assert.equal(d.w.sessionStorage.getItem('noevia.v2.diary.draft:u1:2026-11-30'), '{"text":"x"}');
    assert.equal(d.w.localStorage.getItem(MARKER), null);
    assert.match(d.text(), /Your session ended/);
  });
});
