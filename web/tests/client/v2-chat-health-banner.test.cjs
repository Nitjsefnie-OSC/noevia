'use strict';
// Slice 13c (Chat parity): A8 unreachable-model in-chat banner backed by GET /api/health.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = {
  projects: [],
  freeChats: [{ id: 'c1', title: 'Existing chat', updatedAt: 2, createdAt: 1 }],
};

async function mountChat(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(ChatSurface)))));
  await d.settle(150);
}

test('A8: empty Chat shows unreachable-model banner when /api/health reports inferenceUp=false and clears on Retry', async () => {
  let up = false;
  let healthHits = 0;
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [{ name: 'Synth-8B', labels: [] }];
    if (rel === '/api/health') { healthHits++; return { inferenceUp: up, lemonadeUp: up, diaryUp: null, ragAvailable: true, retrieval: 'available' }; }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountChat(d);
    const banner = await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'unreachable banner on empty chat', timeout: 2500 });
    assert.match(banner.textContent, /not responding/i);
    assert.ok(d.byText('[data-chat-health-banner="down"] button', 'Open Engine'), 'admin sees Open Engine link');
    const retry = d.byText('[data-chat-health-banner="down"] button', 'Retry');
    assert.ok(retry, 'Retry button present');
    const beforeHits = healthHits;
    up = true;
    await d.click(retry);
    await d.waitFor(() => !d.q('[data-chat-health-banner="down"]'), { what: 'banner cleared after Retry', timeout: 2500 });
    assert.ok(healthHits > beforeHits, 'Retry re-queried /api/health');
  });
});

test('A8: member sees unreachable banner without admin Open Engine button; healthy server shows no banner', async () => {
  let up = false;
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [{ name: 'Synth-8B', labels: [] }];
    if (rel === '/api/health') return { inferenceUp: up, lemonadeUp: up, diaryUp: null, ragAvailable: true, retrieval: 'available' };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'member sees banner', timeout: 2500 });
    assert.equal(d.byText('[data-chat-health-banner="down"] button', 'Open Engine'), undefined, 'member does not see Open Engine');
  });

  up = true;
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await mountChat(d);
    await d.settle(150);
    assert.equal(d.q('[data-chat-health-banner="down"]'), null, 'no banner when inferenceUp=true');
  });
});

test('A8: active chat thread also shows unreachable-model banner and clears on Retry', async () => {
  let up = false;
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/chats/c1/history') return { messages: [{ id: 'm1', role: 'user', content: 'Hello', ts: 1 }, { id: 'm2', role: 'assistant', content: 'Hi there', ts: 2 }] };
    if (rel === '/api/health') return { inferenceUp: up, lemonadeUp: up, diaryUp: null, ragAvailable: true, retrieval: 'available' };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'banner in active chat', timeout: 2500 });
    up = true;
    await d.click(d.byText('[data-chat-health-banner="down"] button', 'Retry'));
    await d.waitFor(() => !d.q('[data-chat-health-banner="down"]'), { what: 'banner cleared in active chat', timeout: 2500 });
  });
});
