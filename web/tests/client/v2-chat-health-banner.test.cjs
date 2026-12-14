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

test('A8: cloud model selected on chat + inferenceUp=false shows no banner', async () => {
  let healthHits = 0;
  const handler = (rel) => {
    if (rel === '/api/workspace') {
      return {
        projects: [],
        freeChats: [{ id: 'c-cloud', title: 'Cloud chat', routing: 'manual', model: 'provider:openai/gpt-4o', updatedAt: 2, createdAt: 1 }],
      };
    }
    if (rel === '/api/features') return { flags: { perChatModel: true }, features: [] };
    if (rel === '/api/chats/c-cloud/history') return { messages: [{ id: 'm1', role: 'user', content: 'Hi', ts: 1 }] };
    if (rel === '/api/health') { healthHits++; return { inferenceUp: false, lemonadeUp: false, diaryUp: null, ragAvailable: true, retrieval: 'available' }; }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat/c-cloud', handler }, async (d) => {
    await mountChat(d);
    await d.settle(200);
    assert.equal(d.q('[data-chat-health-banner="down"]'), null, 'no banner when chat uses a cloud model');
    assert.equal(healthHits, 0, 'does not probe /api/health for a cloud model chat');
  });
});

test('A8: project on a cloud/non-default provider + inferenceUp=false shows no banner; default local provider project shows banner', async () => {
  const providers = [
    { id: 'default', label: 'This server', isDefault: true, managed: true },
    { id: 'openai', label: 'OpenAI', external: true },
  ];
  const workspace = {
    projects: [
      { id: 'p-cloud', name: 'Cloud Proj', provider: 'openai', model: 'gpt-4o', routing: 'manual', chats: [{ id: 'pc1', title: 'Cloud proj chat', updatedAt: 2, createdAt: 1 }] },
      { id: 'p-local', name: 'Local Proj', provider: 'default', routing: 'auto', chats: [{ id: 'pl1', title: 'Local proj chat', updatedAt: 2, createdAt: 1 }] },
    ],
    freeChats: [],
  };
  const handler = (rel) => {
    if (rel === '/api/workspace') return workspace;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/providers') return { providers };
    if (rel === '/api/projects/p-cloud/chats/pc1/history') return { messages: [{ id: 'm1', role: 'user', content: 'Hi', ts: 1 }] };
    if (rel === '/api/projects/p-local/chats/pl1/history') return { messages: [{ id: 'm1', role: 'user', content: 'Hi', ts: 1 }] };
    if (rel === '/api/health') return { inferenceUp: false, lemonadeUp: false, diaryUp: null, ragAvailable: true, retrieval: 'available' };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/pc1', handler }, async (d) => {
    await mountChat(d);
    await d.settle(200);
    assert.equal(d.q('[data-chat-health-banner="down"]'), null, 'no banner for cloud-provider project');
  });
  await withDom(server, { role: 'member', hash: '#/chat/pl1', handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'banner for default local provider project', timeout: 2500 });
  });
});

test('A8: checkHealth overlap guard prevents concurrent /api/health requests', async () => {
  let healthHits = 0;
  let resolveSecond;
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [{ name: 'Synth-8B', labels: [] }];
    if (rel === '/api/health') {
      healthHits++;
      if (healthHits === 1) return { inferenceUp: false, lemonadeUp: false, diaryUp: null, ragAvailable: true, retrieval: 'available' };
      return new Promise((r) => { resolveSecond = () => r({ inferenceUp: true, lemonadeUp: true, diaryUp: null, ragAvailable: true, retrieval: 'available' }); });
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'banner shown', timeout: 2500 });
    assert.equal(healthHits, 1);
    const retry = d.byText('[data-chat-health-banner="down"] button', 'Retry');
    await d.click(retry);
    await d.waitFor(() => healthHits === 2, { what: 'second health check started', timeout: 2000 });
    // Dispatch focus while second health check is still in flight; guard must ignore it.
    d.w.dispatchEvent(new d.w.Event('focus'));
    await d.settle(80);
    assert.equal(healthHits, 2, 'in-flight guard blocks overlapping focus check');
    resolveSecond();
    await d.waitFor(() => !d.q('[data-chat-health-banner="down"]'), { what: 'banner cleared after in-flight check resolves', timeout: 2500 });
  });
});

test('A8: the unreachable-model banner clears by itself when the model comes back (no Retry, no focus)', async () => {
  let up = false;
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [{ name: 'Synth-8B', labels: [] }];
    if (rel === '/api/health') return { inferenceUp: up, lemonadeUp: up, diaryUp: null, ragAvailable: true, retrieval: 'available' };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    // The page re-checks every 15 s while the notice shows; the test runs the same timer fast.
    const real = d.w.setInterval.bind(d.w);
    d.w.setInterval = (fn, ms) => real(fn, ms === 15000 ? 60 : ms);
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="down"]'), { what: 'banner while the model is down', timeout: 2500 });
    up = true;
    await d.waitFor(() => !d.q('[data-chat-health-banner="down"]'), { what: 'banner cleared on its own', timeout: 3000 });
  });
});
