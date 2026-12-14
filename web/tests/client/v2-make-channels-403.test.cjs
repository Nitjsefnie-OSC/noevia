'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Make hides the Channels section when GET /api/channels returns 403 (member without Agents access)', async () => {
  let channelsCalls = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: false }, features: [] };
    if (rel === '/api/workspace') return { projects: [], chats: [] };
    if (rel === '/api/channels') {
      channelsCalls += 1;
      return new Response(JSON.stringify({ error: 'forbidden' }), {
        status: 403,
        headers: { 'content-type': 'application/json' },
      });
    }
    return {};
  };

  await withDom(server, { hash: '#/make', role: 'member', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const h = d.React.createElement;
    const session = { user: { id: 'member-1', username: 'qamember', role: 'member', displayName: 'QA Member' }, authenticated: true };
    await d.mount(
      h(SessionContext.Provider, { value: session },
        h(UnfinishedProvider, null,
          h(WorkspaceProvider, null,
            h(MakeSurface, null))))
    );
    await d.settle(150);

    assert.ok(channelsCalls >= 1, 'GET /api/channels must be queried');
    assert.equal(d.q('[data-make-channels]'), null, 'Channels section must not render on 403');
    assert.equal(d.q('[data-channel-input]'), null, 'Channel input must not render on 403');
  });
});
