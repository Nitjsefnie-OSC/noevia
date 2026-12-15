'use strict';
// B7: "Create a passkey" offered once after a password sign-in, "Set up later" remembered for 30 days in this browser
// (docs/qa/v2-parity-matrix-2026-11-29.md). The device prompt cannot run in jsdom, so the passkey ceremony is a stand-in
// handed to the screen; everything around it (when the offer shows, what is remembered, what is sent) is real.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const DAY = 86400000;
const USER = { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true, onboarded: true };
const KEY = 'noevia-passkey-later:u1';

function world(over = {}) {
  const st = { signedIn: false, user: { ...USER }, failLogin: false, ...over };
  const handler = (rel, method) => {
    if (rel === '/api/setup/status') return { configured: true, publicOrigin: '' };
    if (rel === '/api/auth/session') return st.signedIn ? { user: st.user } : json({ error: 'not signed in' }, 401);
    if (rel === '/api/auth/login/password' && method === 'POST') { if (st.failLogin) return json({ error: 'Wrong username or password.' }, 401); st.signedIn = true; return { user: st.user }; }
    if (rel === '/api/auth/logout') { st.signedIn = false; return { ok: true }; }
    return undefined;
  };
  return { st, handler };
}

async function mountGate(d, { passkeys = true, add } = {}) {
  if (passkeys) d.w.PublicKeyCredential = function PublicKeyCredential() {};
  const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
  const { PasskeyOffer, SetupWizard } = await d.ssr('/src/v2/shell/SetupWizard.tsx');
  const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
  const h = d.React.createElement;
  await d.mount(h(SessionGate, {
    signIn: (p) => h(SignIn, p),
    guided: (p) => (p.mode === 'passkey' ? h(PasskeyOffer, { user: p.user, onFinished: p.onFinished, add }) : h(SetupWizard, { ...p, initialUser: p.user })),
  }, h('p', { id: 'app' }, 'APP')));
  await d.settle();
}

const heading = (d) => d.q('h1')?.textContent ?? '';
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
async function signInWithPassword(d) {
  // The passkey button is the primary one when this browser can; the password form sits behind "Use a password instead".
  const use = button(d, 'Use a password instead');
  if (use) await d.click(use);
  await d.setValue(d.qa('input').find((i) => i.autocomplete.includes('username')), 'sam');
  await d.setValue(d.qa('input').find((i) => i.autocomplete === 'current-password'), 'a long enough password');
  await d.act(async () => { d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
  await d.settle();
}

test('after a password sign-in the passkey is offered, with the reason in plain words', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    assert.match(heading(d), /Sign in to Noevia/);
    await signInWithPassword(d);
    assert.match(heading(d), /Secure your account/);
    assert.match(d.text(), /fingerprint, face or screen lock/);
    assert.ok(button(d, 'Create a passkey') && button(d, 'Set up later'));
    assert.equal(d.q('#app'), null, 'the app waits behind the offer');
  });
});

test('"Set up later" opens the app and is remembered for this account; the next password sign-in goes straight in', async () => {
  const { st, handler } = world();
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    await signInWithPassword(d);
    await d.click(button(d, 'Set up later'));
    await d.settle();
    assert.equal(d.q('#app')?.textContent, 'APP');
    const at = Number(d.w.localStorage.getItem(KEY));
    assert.ok(at > 0 && Date.now() - at < 5000, 'the time it was chosen is kept (a timestamp, nothing secret)');
    // Sign out and in again: no second offer inside 30 days.
    st.signedIn = false;
    d.w.dispatchEvent(new d.w.Event('noevia:unauthorized'));
    await d.settle();
    assert.match(heading(d), /Sign in to Noevia/);
    await signInWithPassword(d);
    assert.equal(d.q('#app')?.textContent, 'APP', 'remembered: no offer');
  });
});

test('after 30 days "Set up later" has lapsed and the offer comes back; a time in the future counts as not chosen', async () => {
  for (const [ago, offered] of [[29 * DAY, false], [31 * DAY, true], [-5 * DAY, true]]) {
    const { handler } = world();
    await withDom(server, { handler }, async (d) => {
      d.w.localStorage.setItem(KEY, String(Date.now() - ago));
      await mountGate(d);
      await signInWithPassword(d);
      assert.equal(heading(d).includes('Secure your account'), offered, `${ago / DAY} days ago`);
    });
  }
});

test('creating a passkey ends the "later" memory and opens the app; a failed ceremony says so in plain words and keeps the offer', async () => {
  const { handler } = world();
  await withDom(server, { handler }, async (d) => {
    d.w.localStorage.setItem(KEY, String(Date.now() - 40 * DAY));
    let tries = 0;
    const add = async () => { tries += 1; if (tries === 1) throw new Error('Your device could not create a passkey just now. Try again.'); };
    await mountGate(d, { add });
    await signInWithPassword(d);
    await d.click(button(d, 'Create a passkey'));
    await d.settle();
    assert.match(d.text(), /could not create a passkey just now/);
    assert.match(heading(d), /Secure your account/);
    assert.equal(d.q('#app'), null);
    await d.click(button(d, 'Create a passkey'));
    await d.settle();
    assert.equal(tries, 2);
    assert.equal(d.q('#app')?.textContent, 'APP');
    assert.equal(d.w.localStorage.getItem(KEY), null, 'a passkey ends the "later" memory');
  });
});

test('no offer when this browser cannot make passkeys, when a session is restored, or when the account still has its start to finish', async () => {
  // A browser with no passkey support.
  await withDom(server, { handler: world().handler }, async (d) => {
    await mountGate(d, { passkeys: false });
    await signInWithPassword(d);
    assert.equal(d.q('#app')?.textContent, 'APP');
  });
  // Already signed in on load (an open tab, a reload): the app, with no offer.
  await withDom(server, { handler: world({ signedIn: true }).handler }, async (d) => {
    await mountGate(d);
    assert.equal(d.q('#app')?.textContent, 'APP');
    assert.doesNotMatch(d.text(), /Secure your account/);
  });
  // An unfinished start comes first: the wizard ends with its own passkey step.
  await withDom(server, { handler: world({ user: { ...USER, onboarded: false } }).handler }, async (d) => {
    await mountGate(d);
    await signInWithPassword(d);
    assert.doesNotMatch(heading(d), /Secure your account/);
    assert.equal(d.q('#app'), null);
  });
});

test('a refused password shows the sign-in error and no offer', async () => {
  const { handler } = world({ failLogin: true });
  await withDom(server, { handler }, async (d) => {
    await mountGate(d);
    await signInWithPassword(d);
    assert.doesNotMatch(d.text(), /Secure your account/);
    assert.match(d.text(), /Wrong username or password\./);
  });
});

test('only a password sign-in or an accepted invitation offers a passkey: passkey sign-in and a restored session do not', () => {
  const session = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'data', 'session.tsx'), 'utf8');
  assert.match(session, /passwordLogin\(username, password\);[\s\S]*?setPhase\(nextPhase\(result\.user, hasGuided\.current, passkeys === 'ok'\)\)/);
  assert.match(session, /acceptInvitation\([\s\S]*?nextPhase\(user, hasGuided\.current, passkeys === 'ok'\)/);
  assert.match(session, /signInWithPasskey\(username\), hasGuided\.current\)\)/);
  assert.match(session, /nextPhase\(user, hasGuided\.current\) : \{ kind: 'signed-out' \}/);
  const offer = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'shell', 'SetupWizard.tsx'), 'utf8');
  assert.match(offer, /deferPasskeyStep\(user\.id\)/);
  assert.match(offer, /clearPasskeyStepDeferral\(user\.id\)/);
});
