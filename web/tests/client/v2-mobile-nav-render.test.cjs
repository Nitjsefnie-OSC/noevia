'use strict';
// The phone navigation, rendered (not read as source): the real AppShell in jsdom with matchMedia reporting the mobile breakpoint
// (useIsMobile reads window.matchMedia('(max-width: 767px)')). Same harness as v2-entry-routes.test.cjs. jsdom is not a real browser:
// layout, safe areas and touch are not covered.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }] };
const SUMMARY = { needsYou: 0, unread: 0, running: 0, since: 1, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
// Agents is on for this account (the features flag and the summary probe both answer): the bottom bar offers it.
const handler = (rel) => {
  if (rel === '/api/workspace') return WS;
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return SUMMARY;
  return undefined;
};

async function phone(d) {
  d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.waitFor(() => bar(d), { what: 'the bottom bar' });
  await d.settle(300);
}
const bar = (d) => d.q('nav[aria-label="Main"]');
const barButton = (d, label) => [...bar(d).querySelectorAll('button')].find((b) => b.textContent.trim() === label);
const trimmed = (el) => [...el.querySelectorAll('button')].map((b) => b.textContent.trim());

test('phone: the bottom bar is Agents, Chat, Diary and More, in that order (the desktop switch order, L38 PR 4)', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    assert.ok(bar(d), 'the bottom bar is there');
    assert.deepEqual(trimmed(bar(d)), ['Agents', 'Chat', 'Diary', 'More']);
  });
});

test('phone: on #/projects the mode you came from stays lit and More is not a place (L38 PR 4)', async () => {
  await withDom(server, { role: 'admin', hash: '#/projects', handler }, async (d) => {
    await phone(d);
    assert.equal(barButton(d, 'More').getAttribute('aria-current'), null);
    assert.equal(bar(d).querySelectorAll('[aria-current]').length, 1, 'exactly one tab is lit');
  });
});

test('phone: More lists Projects, Models and Settings, and keeps the profile button', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    await d.click(barButton(d, 'More'));
    const dlg = d.q('[role="dialog"]');
    assert.ok(dlg, 'More opens a drawer');
    const tiles = [...dlg.querySelectorAll('.more-tile[data-more-page], .more-tile[data-more-engine]')].map((n) => n.textContent.trim());
    // The Engine page is called Models (Models & connections) in the navigation since 2026-12-01.
    assert.ok(tiles.includes('Projects') && tiles.includes('Models'), `the pages: ${tiles.join('|')}`);
    // L48 (live use): the sheet says it has settings, so Settings is a tile of its own on a phone, not only in the profile menu.
    assert.ok(tiles.includes('Settings'), `a Settings tile: ${tiles.join('|')}`);
    assert.equal(dlg.querySelectorAll('[data-profile-button]').length, 1, 'one profile button');
  });
});

test('phone: there is no sidebar; More lists the chats and repeats no bottom-bar entry as a page', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    assert.equal(d.q('button[aria-label="Chats"]'), null, 'no hamburger');
    await d.click(barButton(d, 'More'));
    const dlg = d.q('[role="dialog"]');
    await d.waitFor(() => /Live chat/.test(dlg.textContent), { what: 'the chats' });
    const labels = [...dlg.querySelectorAll('.more-tile')].map((n) => n.textContent.trim());
    for (const gone of ['Chat', 'Agents', 'Diary']) assert.equal(labels.includes(gone), false, `${gone} is not a tile: ${labels.join('|')}`);
  });
});

// The Settings page is its own lazy chunk: wait for it instead of a fixed pause, so a slow build box does not fail the test.
const until = (d, check, what) => d.waitFor(check, { what });
const searchBox = (d) => d.q('input[type="search"][aria-label="Search settings"]');
// Settings is the profile button's menu in the More sheet (the one way in, L38 PR 3).
async function chooseSettingsInMore(d) {
  await d.click(barButton(d, 'More'));
  const profile = await d.waitFor(() => d.q('[role="dialog"] [data-profile-button]'), { what: 'the profile button in More' });
  await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
  await d.click(await d.waitFor(() => d.byText('[role=menuitem]', 'Settings'), { what: 'Settings in the profile menu' }));
}
async function openSettingsFromMore(d) {
  await phone(d);
  await chooseSettingsInMore(d);
  await until(d, () => searchBox(d), 'the Settings search field');
}

test('phone: a Settings search with no match says so and shows no stale page; reopening starts with an empty search', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await openSettingsFromMore(d);
    const page = () => d.q('[data-settings-page]');
    assert.ok(searchBox(d), 'the search field is there');
    assert.ok(page().textContent.includes('Appearance'), 'the list of pages is showing before the search');
    assert.equal(page().querySelector('.sbody'), null, 'on a phone the list is a screen of its own, with no page behind it');
    await d.setValue(searchBox(d), 'zzqxnomatch');
    await d.waitFor(() => [...d.qa('[role="status"]')].some((n) => n.textContent.includes('No page matches that')), { what: 'the no-match message' });
    assert.equal([...d.qa('[role="status"]')].filter((n) => n.textContent.includes('No page matches that')).length, 1, 'the no-match message shows once');
    assert.equal(page().querySelectorAll('nav[aria-label="Settings pages"] button').length <= 1, true, 'no matching pages are listed (only the clear button)');
    assert.ok(page().querySelector('[data-testid="settings-no-match"]'), 'the no-match state replaces the list');
    assert.equal(page().querySelector('h1'), null, 'no stale page heading under a no-match search');
    // Leave with Escape, then reopen.
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await d.waitFor(() => !searchBox(d), { what: 'Settings to close' });
    await chooseSettingsInMore(d);
    await until(d, () => searchBox(d), 'the Settings search field after reopening');
    assert.equal(searchBox(d).value, '', 'the search field is empty after reopening');
  });
});
