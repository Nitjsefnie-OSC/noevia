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


const handlerFor = (health) => (rel) => {
  if (rel === '/api/workspace') return WS;
  if (rel === '/api/features') return { flags: {}, features: [] };
  if (rel === '/api/models/installed') return [{ name: 'Synth-8B', labels: [] }];
  if (rel === '/api/health') return health();
  return undefined;
};
const ok = { inferenceUp: true, lemonadeUp: true, diaryUp: null, ragAvailable: true, retrieval: 'available' };

test('egress: admin sees the gate-down banner with Open Engine, it clears by itself on Retry when the gate is back', async () => {
  let gateUp = false;
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerFor(() => ({ ...ok, egressUp: gateUp })) }, async (d) => {
    await mountChat(d);
    const banner = await d.waitFor(() => d.q('[data-chat-health-banner="egress"]'), { what: 'egress banner', timeout: 2500 });
    assert.match(banner.textContent, /network gate is not answering/i);
    assert.ok(d.byText('[data-chat-health-banner="egress"] button', 'Open Engine'), 'admin can open Engine');
    assert.equal(d.q('[data-chat-health-banner="down"]'), null, 'the model banner is not shown: the model is up');
    gateUp = true;
    await d.click(d.byText('[data-chat-health-banner="egress"] button', 'Retry'));
    await d.waitFor(() => !d.q('[data-chat-health-banner="egress"]'), { what: 'egress banner cleared', timeout: 2500 });
  });
});

test('egress: a member gets the ask-an-administrator wording and no Open Engine button', async () => {
  await withDom(server, { role: 'member', hash: '#/chat', handler: handlerFor(() => ({ ...ok, egressUp: false })) }, async (d) => {
    await mountChat(d);
    const banner = await d.waitFor(() => d.q('[data-chat-health-banner="egress"]'), { what: 'egress banner', timeout: 2500 });
    assert.match(banner.textContent, /Ask an administrator/i);
    assert.equal(d.byText('[data-chat-health-banner="egress"] button', 'Open Engine'), undefined);
  });
});

test('egress: no banner when no gate is configured (egressUp absent) or the gate is up; both banners can show together', async () => {
  for (const health of [() => ok, () => ({ ...ok, egressUp: true })]) {
    await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerFor(health) }, async (d) => {
      await mountChat(d);
      await d.settle(150);
      assert.equal(d.q('[data-chat-health-banner="egress"]'), null);
    });
  }
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerFor(() => ({ ...ok, inferenceUp: false, lemonadeUp: false, egressUp: false })) }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.q('[data-chat-health-banner="egress"]') && d.q('[data-chat-health-banner="down"]'), { what: 'both banners', timeout: 2500 });
  });
});
