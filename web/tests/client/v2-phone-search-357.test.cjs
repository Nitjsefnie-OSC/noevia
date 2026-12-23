'use strict';
// #357: on a phone there was no touch way to search chats (the chat filter opened only with Ctrl/Cmd+K). The Chat menu
// starts with a Search chats button. Rendered, not read as source: the real AppShell in jsdom with matchMedia reporting the mobile breakpoint (same
// harness as v2-mobile-nav-render.test.cjs). jsdom has no layout, so the 44 px touch target is asserted from the style sheet; the real size
// is measured in a browser by qa/v2-phone-search-357.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [
  { id: 'c1', title: 'Alpha plan', updatedAt: 3, createdAt: 1 },
  { id: 'c2', title: 'Beta notes', updatedAt: 2, createdAt: 1 },
] };
const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);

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
  await d.waitFor(() => d.q('main [data-menu-button]'), { what: 'the menu button' });
  await d.settle(300);
}
const drawer = (d) => d.q('[role="dialog"]');
const searchButton = (d) => drawer(d).querySelector('button[aria-label="Search chats"]');
const field = (d) => drawer(d).querySelector('input[aria-label^="Search chats"]');
const openDrawer = async (d) => { await d.click(d.q('main [data-menu-button]')); assert.ok(drawer(d), 'the menu is open'); await d.waitFor(() => /Alpha plan/.test(drawer(d).textContent), { what: 'the chats' }); };

test('phone: the Chat menu has a Search chats button with a name and a 44 px touch target', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    await openDrawer(d);
    const btn = searchButton(d);
    assert.ok(btn, 'the menu has a button named "Search chats"');
    const css = require('node:fs').readFileSync(require('node:path').join(__dirname, '../../src/v2/shell/phone-menu.css'), 'utf8');
    assert.match(css, /\.phone-menu \.rail-search \{ min-height: 44px \}/);
    assert.equal(field(d), null, 'the filter field is not open until asked for');
  });
});

test('phone: tapping Search chats closes the menu and opens the one search palette with its box focused, and typing narrows the chats', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    await openDrawer(d);
    assert.match(drawer(d).textContent, /Alpha plan/);
    assert.match(drawer(d).textContent, /Beta notes/);
    await d.click(searchButton(d));
    const box = await d.waitFor(() => d.q('[role="dialog"] input[data-palette-input]'), { what: 'the palette box' });
    assert.equal(d.w.document.activeElement, box, 'the box has focus, so a phone keyboard opens');
    assert.equal(d.qa('[role="dialog"]').length, 1, 'the menu closed: only the palette is open');
    await d.setValue(box, 'beta');
    await d.waitFor(() => !/Alpha plan/.test(d.q('[role="dialog"]').textContent), { what: 'the list to narrow' });
    assert.match(d.q('[role="dialog"]').textContent, /Beta notes/);
    assert.doesNotMatch(d.q('[role="dialog"]').textContent, /Alpha plan/);
  });
});
