'use strict';
// web#365: Back with Settings open went past the chat under it. Settings is a routed page now (#/settings/<page>): opening it adds one history entry, Back or Esc returns to the page it was opened from, and closing leaves no extra entry.
// jsdom through Vite SSR with a fetch stub; jsdom keeps a real session history, but it is not a real browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c0', title: 'Earlier chat', updatedAt: 1, createdAt: 1 }, { id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 2 }] };
const handler = (rel, method) => {
  if (rel === '/api/workspace') return WS;
  if (/^\/api\/chats\/[^/]+\/history$/.test(rel) && method === 'GET') return { history: [{ role: 'user', content: 'hello there' }, { role: 'assistant', content: 'Loaded reply.' }], revision: 'r1' };
  if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
  return undefined;
};

async function shell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(300);
}

const dialog = (d) => d.q('[data-settings-page]');
const key = async (d, init) => { await d.act(async () => { (d.w.document.activeElement || d.w.document.body).dispatchEvent(new d.w.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })); }); };
const back = async (d) => { await d.act(async () => { d.w.history.back(); }); await d.settle(80); };
/** An earlier chat, then the chat under test, as two history entries. */
async function inSecondChat(d) {
  await shell(d);
  await d.act(async () => { d.w.location.hash = '#/chat/c1'; });
  await d.waitFor(() => /Loaded reply\./.test(d.text()), { what: 'the chat' });
}
async function openSettings(d) {
  await key(d, { key: ',', ctrlKey: true });
  await d.waitFor(() => dialog(d), { what: 'Settings open' });
  await d.settle(80);
}

test('Back with Settings open returns to the chat it was opened from; the next Back leaves the chat as usual', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c0', handler }, async (d) => {
    await inSecondChat(d);
    await openSettings(d);
    assert.match(d.w.location.hash, /^#\/settings/, 'Settings is its own address');
    await back(d);
    await d.waitFor(() => !dialog(d), { what: 'Settings left by Back' });
    assert.equal(d.w.location.hash, '#/chat/c1', 'back in the chat it was opened from');
    await back(d);
    await d.waitFor(() => d.w.location.hash === '#/chat/c0', { what: 'the earlier chat' });
  });
});

test('closing Settings with Esc leaves no extra entry behind: one Back goes to the earlier chat', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c0', handler }, async (d) => {
    await inSecondChat(d);
    for (let i = 0; i < 2; i++) {
      await openSettings(d);
      await key(d, { key: 'Escape' });
      await d.waitFor(() => !dialog(d) && d.w.location.hash === '#/chat/c1', { what: 'Settings closed and its entry gone' });
    }
    await back(d);
    await d.waitFor(() => d.w.location.hash === '#/chat/c0', { what: 'the earlier chat' });
  });
});

test('switching pages inside Settings adds no entry, and a link out of Settings goes to the other page; Back returns to Settings, then to the chat', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c0', handler }, async (d) => {
    await inSecondChat(d);
    await openSettings(d);
    await d.click(d.qa('[data-settings-page] nav button').find((b) => b.textContent.trim() === 'Memory'));
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/settings/memory');
    const { go } = await d.ssr('/src/v2/shell/routes.ts');
    await d.act(async () => { go('engine', 'connections'); });
    await d.waitFor(() => d.w.location.hash === '#/engine/connections' && !dialog(d), { what: 'the other page, Settings left' });
    await back(d);
    await d.waitFor(() => d.w.location.hash === '#/settings/memory', { what: 'Settings again, on the page that was open' });
    await back(d);
    await d.waitFor(() => d.w.location.hash === '#/chat/c1', { what: 'back in the chat (one entry for all the Settings pages)' });
  });
});
