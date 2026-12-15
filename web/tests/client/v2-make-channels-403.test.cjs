'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Make skips /api/channels when Agents is unavailable and hides Channels on 403 when Agents is enabled', async () => {
  // 1. Agents flag off: Make uses useAgentChannels() gated by useAgentsAvailable() so zero 403 console noise occurs.
  let callsOff = 0;
  const handlerOff = (rel) => {
    if (rel === '/api/features') return { flags: { agents: false }, features: [] };
    if (rel === '/api/workspace') return { projects: [], chats: [] };
    if (rel === '/api/channels') {
      callsOff += 1;
      return new Response(JSON.stringify({ error: 'forbidden' }), { status: 403, headers: { 'content-type': 'application/json' } });
    }
    return {};
  };

  await withDom(server, { hash: '#/make', role: 'member', handler: handlerOff }, async (d) => {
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
            h(MakeSurface, null)))),
    );
    await d.settle(150);

    assert.equal(callsOff, 0, 'Make must not probe /api/channels when Agents is unavailable');
    assert.equal(d.q('[data-make-channels]'), null, 'Channels section must not render when Agents is unavailable');
    assert.equal(d.q('[data-channel-input]'), null, 'Channel input must not render when Agents is unavailable');
  });

  // 2. Agents available but /api/channels returns 403: Make still hides Channels cleanly.
  let calls403 = 0;
  const handler403 = (rel) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel === '/api/workspace') return { projects: [], chats: [] };
    if (rel === '/api/channels') {
      calls403 += 1;
      return new Response(JSON.stringify({ error: 'forbidden' }), { status: 403, headers: { 'content-type': 'application/json' } });
    }
    return {};
  };

  await withDom(server, { hash: '#/make', role: 'member', handler: handler403 }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    const session = { user: { id: 'member-1', username: 'qamember', role: 'member', displayName: 'QA Member' }, authenticated: true };
    await d.mount(
      h(AgentsAvailabilityOverride, { value: { available: true, settled: true } },
        h(SessionContext.Provider, { value: session },
          h(UnfinishedProvider, null,
            h(WorkspaceProvider, null,
              h(MakeSurface, null))))),
    );
    await d.settle(150);

    assert.ok(calls403 >= 1, 'GET /api/channels queried when Agents is available');
    assert.equal(d.q('[data-make-channels]'), null, 'Channels section must not render on 403');
  });
});
