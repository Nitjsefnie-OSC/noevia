'use strict';
// L41 S3: a wide screen has no Engine or AI page. Those addresses open the Models page of the Settings dialog, which holds
// everything the full page had. A phone keeps the full page. jsdom through Vite SSR with a fetch stub; synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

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
const unified = (d) => d.q('[data-settings-modal] [data-engine-unified]');
const composer = (d) => d.q('textarea[aria-label="Message"]');
const go = async (d, hash) => { await d.act(async () => { d.w.location.hash = hash; }); await d.settle(120); };
const models = async (d) => { await d.waitFor(() => unified(d), { what: 'the Models page in the dialog' }); await d.settle(150); };
const close = async (d) => { await d.click(modal(d).querySelector('[data-slot="dialog-close"]')); await d.waitFor(() => !modal(d), { what: 'closed' }); };

test('every old Engine and AI address has a Models page address', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const { modelsModalHash } = await d.ssr('/src/v2/shell/routes.ts');
    const want = {
      '#/engine': '#/settings/engine', '#/engine/get': '#/settings/engine#get', '#/engine/live': '#/settings/engine#live',
      '#/engine/machines': '#/settings/engine#machines', '#/ai': '#/settings/engine#ai', '#/ai/models': '#/settings/engine#ai-models',
      '#/ai/who': '#/settings/engine#ai-who', '#/chat': null, '#/settings/engine': null, '#/engines': null,
    };
    for (const [from, to] of Object.entries(want)) assert.equal(modelsModalHash(from), to, from);
  });
});

test('a typed #/engine opens the Models page in the dialog over chat, with the whole page in it', async () => {
  await withDom(server, { hash: '#/engine', handler }, async (d) => {
    await shell(d);
    await models(d);
    assert.equal(d.w.location.hash, '#/settings/engine');
    assert.ok(unified(d).querySelector('[data-engine-section="defaults"]'), 'the person\'s own chat defaults');
    assert.ok(unified(d).querySelector('[data-engine-section="models"]'), 'installed models');
    assert.ok(unified(d).querySelector('[data-engine-section="advanced"]'), 'tuning, memory, usage');
    assert.equal(unified(d).querySelectorAll('h1').length, 0, 'the Settings page heading is the only one');
    await close(d);
    assert.equal(d.w.location.hash, '#/chat');
  });
});

test('an Engine link from a chat opens the dialog over it, and closing returns to that chat with its draft', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await shell(d);
    await go(d, '#/chat/c1');
    await d.waitFor(() => /Loaded reply\./.test(d.text()), { what: 'the chat' });
    await d.setValue(composer(d), 'half a thought');
    const box = composer(d);
    await go(d, '#/engine/get');
    await models(d);
    assert.equal(d.w.location.hash, '#/settings/engine#get', 'the part asked for stays in the address');
    assert.ok(box.isConnected, 'the chat under the dialog was not taken down');
    await close(d);
    await d.waitFor(() => d.w.location.hash === '#/chat/c1', { what: 'back to the chat' });
    assert.equal(composer(d)?.value, 'half a thought');
  });
});

test('moving around inside the Models page replaces the address, so one close still leaves Settings', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await shell(d);
    await go(d, '#/chat/c1');
    const { go: goTo } = await d.ssr('/src/v2/shell/routes.ts');
    await d.act(async () => { goTo('ai'); });
    await models(d);
    assert.equal(d.w.location.hash, '#/settings/engine#ai');
    const length = d.w.history.length;
    await d.act(async () => { goTo('ai', 'models'); });
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/settings/engine#ai-models');
    assert.equal(d.w.history.length, length, 'no extra history entry');
    await close(d);
    await d.waitFor(() => d.w.location.hash === '#/chat/c1', { what: 'back to the chat' });
  });
});

test('a phone keeps the full Engine page', async () => {
  await withDom(server, { hash: '#/engine', handler, before: phone }, async (d) => {
    phone(d);
    await shell(d);
    await d.waitFor(() => d.q('[data-engine-unified]'), { what: 'the Engine page' });
    assert.equal(d.w.location.hash, '#/engine');
    assert.equal(modal(d), null);
  });
});

test('a phone address for a part of the Models page is that part\u2019s own full page', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const { modelsPhoneHash } = await d.ssr('/src/v2/shell/routes.ts');
    const want = { '': null, get: '#/engine/get', live: '#/engine/live', machines: '#/engine/machines', ai: '#/ai', 'ai-models': '#/ai/models', 'ai-who': '#/ai/who' };
    for (const [part, to] of Object.entries(want)) assert.equal(modelsPhoneHash(part), to, part || '(none)');
  });
});

test('one chip gets a model: it opens the panel and keeps the address on the part', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await shell(d);
    await go(d, '#/settings/engine');
    await models(d);
    const chip = unified(d).querySelector('[data-engine-jump] [data-jump="get"]');
    assert.ok(chip, 'the chip is there for an administrator');
    assert.match(unified(d).querySelector('[data-engine-jump]').className, /flex-wrap/, 'inside the dialog the chips wrap instead of running off the edge');
    assert.equal(unified(d).querySelector('[data-engine-get-panel]'), null, 'the panel starts closed');
    await d.click(chip);
    await d.waitFor(() => unified(d).querySelector('[data-engine-get-panel]'), { what: 'the Get a model panel' });
    assert.equal(d.w.location.hash, '#/settings/engine#get');
  });
});

test('the Get a model chip opens the panel again after it was hidden, with the address already on the part', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await shell(d);
    await go(d, '#/settings/engine#get');
    await models(d);
    await d.waitFor(() => unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel, opened by its address' });
    await d.click(unified(d).querySelector('[data-engine-toggle="get"]'));
    await d.waitFor(() => !unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel hidden' });
    assert.equal(d.w.location.hash, '#/settings/engine#get', 'hiding keeps the address');
    await d.click(unified(d).querySelector('[data-engine-jump] [data-jump="get"]'));
    await d.waitFor(() => unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel back' });
    assert.equal(d.w.location.hash, '#/settings/engine#get');
  });
});

test('the older #downloads address behaves the same way for the chip', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await shell(d);
    await go(d, '#/settings/engine#downloads');
    await models(d);
    await d.waitFor(() => unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel by the older address' });
    await d.click(unified(d).querySelector('[data-engine-toggle="get"]'));
    await d.waitFor(() => !unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel hidden' });
    await d.click(unified(d).querySelector('[data-engine-jump] [data-jump="get"]'));
    await d.waitFor(() => unified(d).querySelector('[data-engine-get-panel]'), { what: 'the panel back from #downloads' });
  });
});

test('#models is the installed models part of the page, and Provider details then opens on Providers', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const { SECTION_FOR, providerPart } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    assert.equal(SECTION_FOR.models, 'models', 'the address names the installed models section');
    const want = { models: '', get: '', downloads: '', live: '', ai: '', who: 'who', 'ai-who': 'who', 'ai-models': 'models' };
    for (const [part, tab] of Object.entries(want)) assert.equal(providerPart(part), tab, part);
    await shell(d);
    await go(d, '#/settings/engine#models');
    await models(d);
    assert.ok(unified(d).querySelector('[data-engine-section="models"]'), 'that section is on the page');
  });
});
