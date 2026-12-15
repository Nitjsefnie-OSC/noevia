'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function mountMake(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(AgentsAvailabilityOverride, { value: { available: true, settled: true } },
            h(MakeSurface, null)))))
  );
  await d.settle();
}

test('PR C: MakeSurface renders channels empty state, creates a channel, lists it, deletes with confirmation, and shows error on failure', async () => {
  const channels = [];
  let failPost = false;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel === '/api/workspace') return { projects: [], chats: [] };
    if (rel === '/api/channels' && method === 'POST') {
      if (failPost) return new Response(JSON.stringify({ error: 'fail' }), { status: 500, headers: { 'content-type': 'application/json' } });
      const ch = { id: 'ch_1', name: body.name, createdAt: 1700000000000 };
      channels.push(ch);
      return new Response(JSON.stringify({ channel: ch }), { status: 201, headers: { 'content-type': 'application/json' } });
    }
    if (rel === '/api/channels') return { channels };
    if (rel === '/api/channels/ch_1' && method === 'DELETE') {
      channels.length = 0;
      return { deleted: true };
    }
    return {};
  };

  await withDom(server, { hash: '#/make', handler }, async (d) => {
    await mountMake(d);
    await d.waitFor(() => d.q('[data-channels-empty]'), { what: 'empty channels state' });

    // Create channel "ops"
    await d.setValue(d.q('[data-channel-input]'), 'ops');
    await d.click(d.q('[data-channel-create]'));
    await d.waitFor(() => d.q('[data-channel-item="ch_1"]'), { what: 'created channel listed' });
    assert.match(d.q('[data-channel-item="ch_1"]').textContent, /#ops/);

    // Delete with confirmation
    await d.click(d.q('[data-channel-delete="ch_1"]'));
    await d.waitFor(() => d.q('[data-channel-confirm-delete="ch_1"]'), { what: 'confirm delete button' });
    await d.click(d.q('[data-channel-confirm-delete="ch_1"]'));
    await d.waitFor(() => d.q('[data-channels-empty]'), { what: 'channel removed and empty state restored' });

    // Error state on failed create
    failPost = true;
    await d.setValue(d.q('[data-channel-input]'), 'bad');
    await d.click(d.q('[data-channel-create]'));
    await d.waitFor(() => d.q('[data-channel-error]'), { what: 'create error alert' });
  });
});
