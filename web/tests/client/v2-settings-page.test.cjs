'use strict';
// The Settings page (shell/SettingsPage.tsx): typing in the search box keeps focus, phone layout columns, Esc after a direct load, Esc in the search box,
// and opening a page from code. jsdom through Vite SSR with a fetch stub; it is not a real browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [] };
const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);
const phone = (d) => { d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} }); };
const esc = async (d, target) => { await d.act(async () => { (target || d.w.document).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); }); await d.settle(60); };

async function mountPage(d) {
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle();
}
async function shell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(300);
}
const searchBox = (d) => d.q('[data-settings-search]');

test('typing "back" in the search box keeps focus in the box while the page switches to Backups', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/appearance', handler: () => json({}, 404) }, async (d) => {
    await mountPage(d);
    const box = searchBox(d);
    box.focus();
    assert.equal(d.w.document.activeElement, box);
    for (const typed of ['b', 'ba', 'bac', 'back']) {
      await d.setValue(searchBox(d), typed);
      await d.settle(40);
      assert.equal(d.w.document.activeElement, searchBox(d), `focus is still in the search box after "${typed}"`);
    }
    assert.equal(searchBox(d).value, 'back');
    assert.equal(d.q('[data-settings-page] h1').textContent.trim(), 'Privacy & Data', 'the page followed the search');
    assert.ok(d.q('[data-settings-section="backups"]'), 'Backups section rendered inside Privacy & Data');
  });
});

test('Phone layout on a wide window: the list or the page is the one child that takes the whole row', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings', handler: () => json({}, 404) }, async (d) => {
    phone(d);
    await mountPage(d);
    assert.match(d.q('[data-settings-page] nav').className, /\bsnav-list\b/);
    await d.click(d.q('[data-settings-group-btn="chat-assistant"]'));
    await d.settle(60);
    assert.match(d.q('[data-settings-page] .sbody').className, /\bsbody-only\b/);
  });
  await withDom(server, { role: 'admin', hash: '#/settings/memory', handler: () => json({}, 404) }, async (d) => {
    await mountPage(d);
    assert.doesNotMatch(d.q('[data-settings-page] .sbody').className, /sbody-only/, 'wide layout keeps both columns');
  });
  const css = fs.readFileSync(path.join(__dirname, '../../src/v2/prototype.css'), 'utf8');
  assert.match(css, /\.settings > \.snav-list, \.settings > \.sbody-only \{ grid-column: 1 \/ -1 \}/, 'the single child spans the grid, whatever the window width');
});

test('after a direct load of #/settings/<page>, Esc goes to chat by replacing the entry, and a second Esc does nothing', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/memory', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('[data-settings-page]'), { what: 'the page' });
    const entries = d.w.history.length;
    await esc(d);
    await d.waitFor(() => d.w.location.hash === '#/chat', { what: 'chat after Esc' });
    assert.equal(d.w.history.length, entries, 'replaced, not pushed');
    assert.equal(d.q('[data-settings-page]'), null);
    await esc(d);
    assert.equal(d.w.location.hash, '#/chat', 'no loop');
    assert.equal(d.w.history.length, entries);
  });
});

test('Esc in the search box clears the query first; a second Esc leaves Settings', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/memory', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => searchBox(d), { what: 'the search box' });
    await d.setValue(searchBox(d), 'memory');
    searchBox(d).focus();
    await esc(d, searchBox(d));
    assert.equal(searchBox(d).value, '', 'the first Esc clears the query');
    assert.ok(d.q('[data-settings-page]'), 'and stays on the page');
    await esc(d, searchBox(d));
    await d.waitFor(() => d.w.location.hash === '#/chat', { what: 'the second Esc leaves' });
  });
});

test('opening Settings from code on a named page lands on that page with its heading', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await shell(d);
    const nav = await d.ssr('/src/v2/shell/settings-nav.ts');
    await d.act(async () => { nav.openSettingsPage('Integrations'); });
    await d.waitFor(() => d.w.location.hash === '#/settings/accounts-ai#integrations', { what: 'redirected to Accounts & AI' });
    assert.equal(d.q('[data-settings-page] h1').textContent.trim(), 'Accounts & AI');
    assert.equal(d.q('[data-section-toggle="integrations"]')?.getAttribute('aria-expanded'), 'true', 'Integrations section expanded on deep link');
  });
});
