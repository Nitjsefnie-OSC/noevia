'use strict';
// L41 S1: on desktop and tablet Settings is a dialog over the page you came from; that page stays mounted and keeps its
// own address. A phone still shows Settings as a page. jsdom through Vite SSR with a fetch stub; synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { openSettingsNav } = require('./settings-nav-helper.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 2 }] };
const handler = (rel, method) => {
  if (rel === '/api/workspace') return WS;
  if (/^\/api\/chats\/[^/]+\/history$/.test(rel) && method === 'GET') return { history: [{ role: 'user', content: 'hello there' }, { role: 'assistant', content: 'Loaded reply.' }], revision: 'r1' };
  if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
  return undefined;
};
const phone = (d) => { d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} }); };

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

const modal = (d) => d.q('[data-settings-modal]');
const page = (d) => d.q('[data-settings-page]');
const composer = (d) => d.q('textarea[aria-label="Message"]');
const press = async (d, el, init) => { await d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })); }); await d.settle(60); };
const escape = (d, el) => press(d, el ?? d.w.document.activeElement ?? d.w.document.body, { key: 'Escape' });
const go = async (d, hash) => { await d.act(async () => { d.w.location.hash = hash; }); await d.settle(80); };
async function openSettings(d) {
  await press(d, d.w.document.activeElement ?? d.w.document.body, { key: ',', ctrlKey: true });
  await d.waitFor(() => page(d), { what: 'Settings open' });
  await d.settle(80);
}
async function inChatWithDraft(d) {
  await shell(d);
  await go(d, '#/chat/c1');
  await d.waitFor(() => /Loaded reply\./.test(d.text()), { what: 'the chat' });
  await d.setValue(composer(d), 'half a thought');
}

test('Settings opens as a dialog over the chat, which stays mounted with its draft; x closes it', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await inChatWithDraft(d);
    const box = composer(d);
    await openSettings(d);
    assert.equal(modal(d).getAttribute('role'), 'dialog');
    assert.ok(modal(d).contains(page(d)), 'the page is inside the dialog');
    assert.ok(box.isConnected, 'the composer under the dialog is the same one');
    assert.equal(box.value, 'half a thought');
    assert.match(d.text(), /Loaded reply\./, 'the chat is still there under the dialog');
    await openSettingsNav(d, 'appearance');
    await d.waitFor(() => d.w.location.hash === '#/settings/appearance', { what: 'the Appearance page' });
    assert.ok(box.isConnected, 'switching pages leaves it alone');
    assert.ok(!d.requests.some((r) => /\/api\/chats\/(appearance|settings)\//.test(r.url)), 'the chat under it never reads a Settings address as its own');
    await d.click(modal(d).querySelector('[data-slot="dialog-close"]'));
    await d.waitFor(() => !modal(d), { what: 'closed by x' });
    assert.equal(d.w.location.hash, '#/chat/c1');
    assert.ok(box.isConnected);
    assert.equal(box.value, 'half a thought');
  });
});

test('a typed Settings address opens the dialog over chat, and names the tab', async () => {
  await withDom(server, { hash: '#/settings/appearance', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => modal(d) && page(d), { what: 'the dialog' });
    await d.waitFor(() => composer(d), { what: 'chat under it' });
    assert.match(d.w.document.title, /^Settings · /);
    await escape(d);
    await d.waitFor(() => !modal(d), { what: 'closed by Escape' });
    assert.equal(d.w.location.hash, '#/chat');
    assert.doesNotMatch(d.w.document.title, /^Settings · /);
  });
});

test('Escape clears the search first, stays for a field with focus, and leaves from the empty search box', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await inChatWithDraft(d);
    await openSettings(d);
    const search = modal(d).querySelector('[data-settings-search]');
    await d.act(async () => { search.focus(); });
    await d.setValue(search, 'theme');
    await escape(d, search);
    assert.ok(modal(d), 'the first Escape only clears the search');
    assert.equal(search.value, '');
    const field = d.w.document.createElement('input');
    modal(d).appendChild(field);
    await d.act(async () => { field.focus(); });
    await escape(d, field);
    assert.ok(modal(d), 'Escape in another field keeps the dialog');
    await d.act(async () => { field.remove(); search.focus(); });
    await escape(d, search);
    await d.waitFor(() => !modal(d), { what: 'closed' });
    assert.equal(d.w.location.hash, '#/chat/c1');
  });
});

test('closing hands focus back to what opened Settings', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await inChatWithDraft(d);
    const box = composer(d);
    await d.act(async () => { box.focus(); });
    await openSettings(d);
    assert.ok(modal(d).contains(d.w.document.activeElement), 'focus moves into the dialog');
    await d.click(modal(d).querySelector('[data-slot="dialog-close"]'));
    await d.waitFor(() => !modal(d), { what: 'closed' });
    await d.waitFor(() => d.w.document.activeElement === box, { what: 'focus back on the composer' });
  });
});

test('on a phone Settings is a tab: a page of its own, and the chat behind it keeps its draft, its history and its name', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    phone(d);
    await shell(d);
    await d.setValue(composer(d), 'half a message');
    const box = composer(d);
    const name = d.w.document.title;
    const asked = () => d.requests.filter((r) => /\/history/.test(r.url)).length;
    const before = asked();
    await d.click(d.q('[data-phone-tab="settings"]'));
    await d.waitFor(() => page(d), { what: 'Settings' });
    assert.equal(modal(d), null, 'not a dialog');
    assert.match(d.w.document.title, /^Settings/);
    assert.equal(composer(d) === box, true, 'the chat was not drawn anew');
    await d.click(d.q('[data-phone-tab="classic"]'));
    await d.waitFor(() => !page(d), { what: 'back in Chat' });
    assert.equal(composer(d)?.value, 'half a message');
    assert.equal(d.w.document.title, name);
    assert.equal(asked(), before, 'nothing was fetched again');
  });
});

/** A window whose width can change while the app is open. */
function resizable(d) {
  let narrow = false;
  const subs = new Set();
  d.w.matchMedia = (query) => ({
    get matches() { return narrow && /max-width:\s*767px/.test(query); },
    media: query,
    addEventListener(_, f) { subs.add(f); },
    removeEventListener(_, f) { subs.delete(f); },
  });
  return async (next) => { narrow = next; await d.act(async () => { [...subs].forEach((f) => f()); }); await d.settle(120); };
}

test('narrowing the window while the dialog is open keeps the dialog and the draft under it', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const resize = resizable(d);
    await inChatWithDraft(d);
    const box = composer(d);
    await openSettings(d);
    await resize(true);
    assert.ok(modal(d), 'still the dialog');
    assert.ok(box.isConnected, 'the chat under it was not taken down');
    assert.equal(box.value, 'half a thought');
    // The narrow layout lists the groups; a group has a way back to the list.
    await d.click(modal(d).querySelector('[data-settings-group-btn="appearance"]'));
    await d.waitFor(() => modal(d).querySelector('[data-settings-back]'), { what: 'the way back' });
    await d.click(modal(d).querySelector('[data-settings-back]'));
    await d.waitFor(() => modal(d).querySelector('[data-settings-group-btn="system"]'), { what: 'the list of groups' });
    await d.click(modal(d).querySelector('[data-slot="dialog-close"]'));
    await d.waitFor(() => !modal(d), { what: 'closed' });
    assert.equal(composer(d)?.value, 'half a thought');
    // Opened at this width it is the phone's Settings tab: a page, with the same chat kept behind it.
    await openSettings(d);
    assert.equal(modal(d), null);
    assert.ok(page(d), 'the page');
    assert.equal(composer(d)?.value, 'half a thought');
  });
});

const FLOW = { id: 'a'.repeat(32), name: 'Ask the model', description: 'One question.', enabled: true, inputs: [], steps: [{ id: 'ask', name: 'Ask', kind: 'model' }], lastRun: null, schedule: null, hasHook: false };
const flowsHandler = (rel, method) => {
  if (rel === '/api/features') return { flags: { nativeWorkflows: true } };
  const at = rel.split('?')[0];
  if (at === '/api/flows' && method === 'GET') return { flows: [FLOW] };
  if (at === '/api/flows/runs') return { runs: [] };
  return handler(rel, method);
};

test('an unsaved workflow survives Settings, and leaving from Settings for another page closes it and asks', async () => {
  await withDom(server, { hash: '#/workflows', handler: flowsHandler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('[data-flows-new]:not([disabled])'), { what: 'the Workflows page' });
    await d.click(d.q('[data-flows-new]'));
    // "New workflow" asks what it should do first; the text is written by hand from there.
    await d.waitFor(() => d.q('[data-flows-draft-write]'), { what: 'the question' });
    await d.click(d.q('[data-flows-draft-write]'));
    const text = () => d.q('[data-flows-editor] textarea');
    await d.waitFor(() => text(), { what: 'the editor' });
    await d.setValue(text(), '{"name":"mine"}');
    await openSettings(d);
    await go(d, '#/settings/appearance');
    assert.ok(modal(d), 'moving inside Settings asks nothing');
    assert.equal(d.q('[data-flows-discard]'), null);
    await go(d, '#/projects');
    await d.waitFor(() => !modal(d), { what: 'the dialog closed' });
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/workflows');
    assert.ok(d.q('[data-flows-discard]'), 'asked, on the page that holds the text');
    assert.equal(text().value, '{"name":"mine"}');
  });
});

