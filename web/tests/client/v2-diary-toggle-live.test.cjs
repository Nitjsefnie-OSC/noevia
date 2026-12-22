'use strict';
// #232: turning the Diary switch on in Settings > Account must show the Diary entry at once (sidebar and phone tabs), and turning it
// off must remove it and move a person who is on the Diary page away. A save the server refuses changes nothing and says so.
// The real SessionGate and AppShell, rendered in jsdom through Vite SSR, with synthetic accounts only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openSettingsNav } = require('./settings-nav-helper.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function world({ diary, failSave = false }) {
  const st = { diary };
  const user = () => ({ id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: st.diary, onboarded: true });
  const handler = (rel, method) => {
    if (rel === '/api/setup/status') return { configured: true, publicOrigin: '' };
    if (rel === '/api/auth/session') return { user: user() };
    if (rel === '/api/profile' && method === 'GET') return { user: user(), passkeys: [], sessions: [] };
    if (rel === '/api/profile/features' && method === 'PUT') { if (failSave) return json({ error: 'boom' }, 500); return { diaryEnabled: st.diary = !st.diary }; }
    if (rel.startsWith('/api/chats') || rel.startsWith('/api/projects')) return [];
    return undefined;
  };
  return { st, handler };
}

async function mountApp(d) {
  const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const h = d.React.createElement;
  await d.mount(h(SessionGate, { signIn: () => h('p', null, 'sign in') }, h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(AgentsAvailabilityProvider, null, h(AreasProvider, null, h(AppShell))))))));
  await d.waitFor(() => d.q('[data-profile-button]') || d.q('button[data-phone-tab="more"]'), { timeout: 30000, what: 'the shell with its profile (or phone More) button' });
  void SettingsPage;
}

const diaryButtons = (d) => d.qa('button, a').filter((b) => b.textContent.trim() === 'Diary' && !b.closest('[role="dialog"]'));
const toAccount = async (d) => {
  // A wide screen has Account as its own page in the sidebar.
  if (d.q('[data-settings-page] .snav-col')) { await openSettingsNav(d, 'account'); return; }
  // On phone, tap Accounts & AI from the 6-group list first.
  const listBtn = d.q('[data-settings-page] nav.snav-list [data-settings-group-btn="accounts-ai"]');
  if (listBtn) await d.click(listBtn);
  const toggle = await d.waitFor(() => d.q('[data-section-toggle="account"]'), { what: 'the Your Noevia account collapsible header' });
  if (toggle.getAttribute('aria-expanded') !== 'true') await d.click(toggle);
};
// Settings is the one item in the profile menu at the foot of the sidebar (L38 PR 3; on a phone, in the More sheet's profile button).
const openSettings = async (d) => {
  const profile = d.q('[data-profile-button]');
  await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
  await d.click(await d.waitFor(() => d.byText('[role=menuitem]', 'Settings'), { what: 'Settings in the profile menu' }));
  await toAccount(d); await d.waitFor(() => d.q('[role="switch"][aria-label="Diary"]'), { what: 'the Diary switch' }); };
// On a phone Settings is the whole screen and Escape does not leave it, so the caller waits on what it wants to see instead.
const closeSettings = async (d, waitClosed = true) => { await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); }); if (waitClosed) await d.waitFor(() => !d.q('[data-settings-page]'), { what: 'Settings closed' }); };
// Waits for the outcome of the save: the switch changed, or the refused save said so.
const flip = async (d) => {
  const sw = () => d.q('[role="switch"][aria-label="Diary"]');
  const before = sw().getAttribute('aria-checked');
  const puts = () => d.requests.filter((r) => r.url === '/api/profile/features' && r.method === 'PUT').length;
  const was = puts();
  await d.click(sw());
  await d.waitFor(() => puts() > was && (sw().getAttribute('aria-checked') !== before || d.qa('[role="status"]').some((n) => n.textContent.trim().length > 0)), { timeout: 30000, what: 'the save answered' });
};
const profileReads = (d) => d.requests.filter((r) => r.url === '/api/profile' && r.method === 'GET').length;

test('desktop: Diary on shows the sidebar entry straight away, off removes it, with no reload', async () => {
  const { handler } = world({ diary: false });
  await withDom(server, { handler }, async (d) => {
    await mountApp(d);
    assert.equal(diaryButtons(d).length, 0, 'Diary off: no Diary entry in the sidebar');
    await openSettings(d);
    await flip(d);
    assert.equal(d.requests.filter((r) => r.url === '/api/profile/features' && r.method === 'PUT').length, 1, 'one save');
    assert.equal(d.requests.filter((r) => r.url === '/api/auth/session').length, 1, 'the session is not read again');
    assert.ok(profileReads(d) <= 2, 'the profile is read again at most once after the save, not in a storm: ' + profileReads(d));
    await closeSettings(d);
    await d.waitFor(() => diaryButtons(d).length > 0, { what: 'the Diary entry' });
    assert.ok(diaryButtons(d).length > 0, 'Diary on: the entry is in the sidebar without a reload');
    await openSettings(d);
    await flip(d);
    await closeSettings(d);
    await d.waitFor(() => diaryButtons(d).length === 0, { what: 'the Diary entry gone' });
    assert.equal(diaryButtons(d).length, 0, 'Diary off again: the entry is gone');
  });
});

test('desktop: turning Diary off while on the Diary page moves to Chat', async () => {
  const { handler } = world({ diary: true });
  await withDom(server, { handler, hash: '#/diary' }, async (d) => {
    await mountApp(d);
    assert.match(d.w.location.hash, /^#\/diary/, 'starts on the Diary page');
    await openSettings(d);
    await flip(d);
    // Settings is a page of its own, so the person stays on it; leaving it must not land back on the Diary page that has just been switched off.
    assert.match(d.w.location.hash, /^#\/settings/, 'the person stays in Settings');
    await closeSettings(d);
    await d.waitFor(() => /^#\/chat/.test(d.w.location.hash), { what: 'moved away from the hidden page' });
    assert.match(d.w.location.hash, /^#\/chat/, 'moved away from the hidden page');
  });
});

test('desktop: a refused save keeps the old state and shows the error', async () => {
  const { handler } = world({ diary: false, failSave: true });
  await withDom(server, { handler }, async (d) => {
    await mountApp(d);
    await openSettings(d);
    await flip(d);
    assert.equal(d.q('[role="switch"][aria-label="Diary"]').getAttribute('aria-checked'), 'false', 'the switch stays off');
    assert.ok(d.qa('[role="status"]').some((n) => n.textContent.trim().length > 0), 'an error is shown');
    await closeSettings(d);
    assert.equal(diaryButtons(d).length, 0, 'still no Diary entry');
  });
});

test('phone: the Diary tab appears right after the switch is turned on', async () => {
  const { handler } = world({ diary: false });
  await withDom(server, { handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: /max-width: 767px/.test(q), addEventListener() {}, removeEventListener() {} });
    await mountApp(d);
    const tab = () => d.qa('nav[data-phone-tabs] button').filter((b) => b.textContent.trim() === 'Diary');
    assert.equal(tab().length, 0, 'Diary off: no Diary tab');
    // Settings on a phone is the profile button in the More sheet (the one way in).
    await d.click(d.q('button[data-phone-tab="more"]'));
    const profile = await d.waitFor(() => d.q('[data-more-sheet] [data-profile-button]'), { what: 'the profile button in More' });
    await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    await d.click(await d.waitFor(() => d.byText('[role=menuitem]', 'Settings'), { what: 'Settings in the profile menu' }));
    await toAccount(d);
    await d.waitFor(() => d.q('[role="switch"][aria-label="Diary"]'), { what: 'the Diary switch' });
    await flip(d);
    await closeSettings(d, false);
    await d.waitFor(() => tab().length === 1, { what: 'the Diary tab' });
    assert.equal(tab().length, 1, 'the Diary tab is there without a reload');
  });
});
