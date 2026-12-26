'use strict';
// Sign-in and account (live check, 24 Dec 2026): the focus is never nowhere after a link, a button or a question goes; one signed-out device is said where its row
// was; and a coding agent the server doesn't run is not called "not installed", which the server does not know. Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const at = (d) => d.w.document.activeElement;
const nowhere = (d) => at(d) === d.w.document.body;
/** Is the focus on `el`? Not assert.equal: a red one would print the whole page and run out of memory. */
const on = (d, el, what = 'the focus') => assert.ok(el && at(d) === el, `${what}: it is on ${at(d)?.outerHTML.slice(0, 120)}`);
/** A browser drops the focus from a button that is switched off; jsdom keeps it, and does not let such a button be blurred either: something else takes the focus and goes. */
const likeABrowser = (d) => { new d.w.MutationObserver(() => { if (!at(d)?.disabled) return; const other = d.w.document.createElement('input'); d.w.document.body.append(other); other.focus(); other.remove(); }).observe(d.w.document.body, { attributes: true, subtree: true, attributeFilter: ['disabled'] }); };
const press = async (d, el) => { el.focus(); await d.click(el); await d.settle(20); };

test('sign-in: "Use a password instead" goes on to the name, or with a name to the password; back again to the passkey button', async () => {
  await withDom(server, { hash: '' }, async (d) => {
    const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
    await d.mount(d.React.createElement(SignIn, { passkeys: 'ok', onSubmit: async () => {}, onPasskey: async () => {}, onAcceptInvite: async () => {}, onResetPassword: async () => {}, onLeaveLink() {} }));
    await d.waitFor(() => d.byText('button', 'Use a password instead'), { what: 'the form' });
    const name = () => d.q('input[autocomplete="username webauthn"]');
    const secret = () => d.q('input[autocomplete="current-password"]');
    await press(d, d.byText('button', 'Use a password instead'));
    assert.ok(secret());
    on(d, name(), 'no name yet: that comes first');
    await d.setValue(name(), 'someone');
    await press(d, d.byText('button', 'passkey instead'));
    assert.equal(secret(), null);
    on(d, d.q('button[type="submit"]'));
    await press(d, d.byText('button', 'Use a password instead'));
    on(d, secret());
  });
});

test('sign-in: refused after a press on the button, the focus is in the password box', async () => {
  await withDom(server, { hash: '' }, async (d) => {
    likeABrowser(d);
    const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
    let tries = 0;
    await d.mount(d.React.createElement(SignIn, { passkeys: 'no-browser', onSubmit: async () => { tries += 1; await new Promise((r) => setTimeout(r, 30)); }, onPasskey: async () => {}, onAcceptInvite: async () => {}, onResetPassword: async () => {}, onLeaveLink() {}, error: 'That did not work.' }));
    await d.waitFor(() => d.q('input[autocomplete="current-password"]'), { what: 'the form' });
    await d.setValue(d.q('input[autocomplete="username webauthn"]'), 'someone');
    await d.setValue(d.q('input[autocomplete="current-password"]'), 'wrong');
    const button = d.q('button[type="submit"]');
    button.focus();
    await d.act(async () => { button.form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await d.waitFor(() => tries === 1 && !d.q('button[type="submit"]').disabled, { what: 'the answer' });
    await d.settle(20);
    on(d, d.q('input[autocomplete="current-password"]'));
  });
});

test('"Delete old chats automatically?": Keep my chats and Escape give the focus back to the choice that stays; so does turning it on', async () => {
  const st = { days: 0 };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel !== '/api/account/retention') return undefined;
    if (method !== 'GET') { st.days = body.days; return { days: st.days, deleted: 0 }; }
    return { days: st.days, periods: [30, 90], preview: { 30: 2, 90: 1 } };
  };
  await withDom(server, { hash: '#/settings/your-data', handler }, async (d) => {
    likeABrowser(d);
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DataPane } = await d.ssr('/src/v2/shell/DataPane.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(E(WorkspaceProvider, null, E(DataPane)));
    const choice = (text) => d.qa('[role="radio"]').find((b) => b.textContent.trim() === text);
    await d.waitFor(() => choice('After 30 days') && !choice('After 30 days').disabled, { what: 'the periods' });
    const ask = async () => { await press(d, choice('After 30 days')); return d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'the question' }); };
    const back = (text) => d.waitFor(() => !d.q('[role="alertdialog"]') && at(d) === choice(text), { timeout: 4000, what: `the focus on ${text}` });
    await ask();
    await press(d, d.byText('[role="alertdialog"] button', 'Keep my chats'));
    await back('Never');
    const dialog = await ask();
    await d.act(async () => { (dialog.contains(at(d)) ? at(d) : dialog).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    await back('Never');
    await ask();
    await press(d, d.qa('[role="alertdialog"] button').at(-1));
    await back('After 30 days');
    assert.equal(st.days, 30);
  });
});

/** The list of devices on its own: `ends` is what the server does with a sign-out, `reads` what it answers when the list is read again. */
async function devices(d, { ends, reads }) {
  const { SignedInDevices } = await d.ssr('/src/v2/shell/SignedInDevices.tsx');
  const E = d.React.createElement;
  const all = [{ id: 's0', current: true, userAgent: '', lastSeenAt: Date.now() }, ...[1, 2, 3, 4].map((i) => ({ id: `s${i}`, userAgent: '', lastSeenAt: Date.now() - i * 1000 }))];
  const asked = [];
  function Page() {
    const [sessions, setSessions] = d.React.useState(all);
    return E(SignedInDevices, { sessions, onSignOut() {}, onEnd: async (id) => { asked.push(id); await ends(id); }, reload: async () => { const left = await reads(sessions, asked); setSessions(left); return left; } });
  }
  await d.mount(E(Page));
  const rows = () => d.qa('[data-device-row="other"]');
  return { asked, rows, out: (row) => [...row.querySelectorAll('button')].at(-1), note: () => d.q('[data-device-ended]') };
}
const without = (list, asked) => list.filter((s) => !asked.includes(s.id));

test('signing out one device: "signed out" only once the server said yes and the row is gone, where the row was, with the focus on it', async () => {
  await withDom(server, { hash: '#/settings/account' }, async (d) => {
    let answer; let list;
    const p = await devices(d, { ends: () => new Promise((r) => { answer = r; }), reads: (s, asked) => new Promise((r) => { list = () => r(without(s, asked)); }) });
    const after = p.rows()[2];
    await press(d, p.out(p.rows()[1]));
    assert.equal(p.note(), null, 'nothing is claimed while the server has not answered');
    await press(d, p.out(p.rows()[1]));
    await press(d, p.out(p.rows()[2]));
    assert.deepEqual(p.asked, ['s2'], 'a second press does nothing while the first one runs');
    await d.act(async () => { answer(); });
    await d.settle(20);
    assert.equal(p.note(), null, 'nor while the row still stands there');
    await press(d, p.out(p.rows()[1]));
    assert.deepEqual(p.asked, ['s2']);
    await d.act(async () => { list(); });
    await d.waitFor(() => p.note(), { timeout: 3000, what: 'the word' });
    assert.equal(p.rows().length, 3);
    assert.match(p.note().textContent, /Signed out that device/);
    assert.ok(p.note().nextElementSibling === after, 'it stands where the row was');
    on(d, p.note());
  });
});

test('signing out one device that did not go, went without a yes, or can\'t be checked: each is said as it is', async () => {
  const no = async () => { throw new Error('not found'); };
  for (const [what, world, words, left] of [
    ['a yes, but it is still in the list', { ends: async () => {}, reads: (s) => s }, /could not be signed out\. It is still signed in/, 4],
    ['a no', { ends: no, reads: (s) => s }, /could not be signed out\. It is still signed in/, 4],
    ['a no, because it had gone already', { ends: no, reads: without }, /is no longer signed in/, 3],
    ['a yes, but the list can\'t be read again', { ends: async () => {}, reads: no }, /could not be loaded again, so it is not certain that this device/, 4],
  ]) {
    await withDom(server, { hash: '#/settings/account' }, async (d) => {
      const p = await devices(d, world);
      await press(d, p.out(p.rows()[1]));
      await d.waitFor(() => p.note(), { timeout: 3000, what });
      assert.match(p.note().textContent, words, what);
      assert.doesNotMatch(p.note().textContent, /Signed out that device/, what);
      assert.equal(p.rows().length, left, what);
      assert.equal(nowhere(d), false, what);
      await press(d, p.out(p.rows()[0]));
      assert.equal(p.asked.length, 2, `${what}: it can be tried again`);
    });
  }
});

test('a coding agent the server does not run is said to be that, in every language, never "not installed"', async () => {
  const { harnessReasonText } = await server.ssrLoadModule('/src/v2/surfaces/AgentHarnesses.tsx');
  assert.equal(harnessReasonText('not_installed'), 'This server uses a different coding agent.');
  const seen = new Set();
  for (const [file, name] of [['en-GB', 'EN_GB'], ['de-DE', 'DE_DE'], ['es-ES', 'ES_ES'], ['fr-FR', 'FR_FR'], ['it-IT', 'IT_IT'], ['nb-NO', 'NB_NO'], ['nl-NL', 'NL_NL'], ['pt-BR', 'PT_BR'], ['sv-SE', 'SV_SE']]) {
    const words = (await server.ssrLoadModule(`/src/v2/i18n/agents/${file}.ts`))[`${name}_AGENTS`]['agents.harness.reason.notInstalled'];
    assert.doesNotMatch(words, /install|instal/i, file);
    seen.add(words);
  }
  assert.equal(seen.size, 9);
});
