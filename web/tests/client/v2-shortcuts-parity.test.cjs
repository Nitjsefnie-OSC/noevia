'use strict';
// Slice 13b (Entry, Routing, Shell & Shortcuts parity):
// - A1: /p/<id>/research and /p/<id>/browser map to #/projects/<id>/research and #/projects/<id>/browser; /settings/keyboard -> #/settings/keybindings.
// - A7: Cmd+/ and ? (outside editable inputs) open Settings > Keybindings; KeybindingsPane lists all global shortcuts.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }] };
const handler = (rel) => {
  if (rel === '/api/workspace') return WS;
  if (rel === '/api/features') return { flags: {}, features: [] };
  if (rel === '/api/models') return { models: [] };
  return undefined;
};

async function shell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(200);
}

test('A1: /p/<id>/research, /p/<id>/browser and /settings/keyboard map to their v2 targets', async () => {
  const { entryAction, hashCommand } = await server.ssrLoadModule('/src/v2/lib/entry-routes.ts');
  assert.deepEqual(entryAction({ pathname: '/p/proj-9/research' }), { kind: 'replace', url: '/#/projects/proj-9/research' });
  assert.deepEqual(entryAction({ pathname: '/p/proj-9/browser' }), { kind: 'replace', url: '/#/projects/proj-9/browser' });
  assert.deepEqual(entryAction({ pathname: '/settings/keyboard' }), { kind: 'replace', url: '/#/settings/keybindings' });
  assert.deepEqual(entryAction({ pathname: '/settings/shortcuts' }), { kind: 'replace', url: '/#/settings/keybindings' });
  assert.equal(hashCommand('#/settings/keybindings'), null, 'a Settings address is a page now, not a command');
});

test('A7: Cmd+/ and ? open Settings > Keybindings with global shortcuts listed; ? ignored in text inputs', async () => {
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await shell(d);

    // Pressing ? while focus is in the chat textarea must NOT open Settings.
    const ta = d.q('textarea');
    assert.ok(ta, 'chat textarea present');
    ta.focus();
    await d.act(async () => { ta.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '?', shiftKey: true, bubbles: true })); });
    await d.settle(60);
    assert.equal(d.q('[data-keybindings-pane]'), null, '? inside textarea does not open Keybindings');

    // Pressing ? outside an input opens Settings on Keybindings.
    d.w.document.body.focus();
    await d.act(async () => { d.w.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '?', shiftKey: true, bubbles: true })); });
    await d.waitFor(() => d.q('[data-keybindings-pane]'), { what: 'Keybindings pane opened by ?', timeout: 3000 });
    const text = d.q('[data-keybindings-pane]').textContent || '';
    assert.match(text, /Search chats/);
    assert.match(text, /Start a new chat/);
    assert.match(text, /Open Settings/);
    assert.match(text, /Show keyboard shortcuts/);
    assert.match(text, /Switch workspace/);

    // Close Settings, then test Ctrl+/ from inside textarea (modifier shortcut works anywhere).
    // Settings is a page now: Esc leaves it for the chat it was opened from.
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await d.waitFor(() => !d.q('[data-keybindings-pane]'), { what: 'Settings closed', timeout: 3000 });
    await d.settle(80);
    const ta2 = d.q('textarea');
    assert.ok(ta2, 'textarea still present');
    ta2.focus();
    await d.act(async () => { ta2.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '/', ctrlKey: true, bubbles: true })); });
    await d.waitFor(() => d.q('[data-keybindings-pane]'), { what: 'Keybindings pane opened by Ctrl+/', timeout: 3000 });
    assert.match(d.q('[data-keybindings-pane]').textContent, /Engine\s*Ctrl\+Shift\+E/, 'the shortcut of the engine panel is listed');
  });
});
