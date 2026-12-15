'use strict';
// Slice 10d (Pro live status bar): renders only when layout.preset === "pro", gates Tasks by Agents availability,
// and jumps to Settings > Layout on Pro badge click.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }] };
const handlerWith = (engineView) => (rel) => {
  if (rel === '/api/workspace') return WS;
  if (rel === '/api/features') return { flags: { agents: true, engineView }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia', status: 'idle', last: null } };
  if (rel === '/api/models') return { models: [] };
  return undefined;
};
const adminHandler = handlerWith(true);

async function mountShell(d) {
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

test('10d: Pro preset renders live status bar and opens Settings > Layout; Standard hides it', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: adminHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'pro' }));
    await mountShell(d);
    const bar = await d.waitFor(() => d.q('[data-pro-status-bar]'), { what: 'Pro status bar', timeout: 2500 });
    assert.ok(bar.querySelector('[data-pro-status-layout]'));
    assert.equal(bar.querySelector('[data-pro-status-engine]'), null, 'the bar has no Engine entry of its own: the top-right Engine pill is the one entry (L38 PR 3)');
    assert.ok(d.q('[data-engine-entry] button'), 'the one Engine entry is drawn');
    assert.ok(bar.querySelector('[data-pro-status-tasks]'));
    await d.click(bar.querySelector('[data-pro-status-layout]'));
    await d.waitFor(() => d.q('[data-layout-history]'), { what: 'Settings > Layout opened', timeout: 3000 });
  });

  await withDom(server, { role: 'admin', hash: '#/chat', handler: adminHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'standard' }));
    await mountShell(d);
    await d.settle(150);
    assert.equal(d.q('[data-pro-status-bar]'), null, 'Standard preset does not show Pro status bar');
  });

  // The status bar claims no engine health and has no Engine entry; the one Engine pill is always drawn.
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(false) }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'pro' }));
    await mountShell(d);
    const bar = await d.waitFor(() => d.q('[data-pro-status-bar]'), { what: 'Pro status bar', timeout: 2500 });
    assert.equal(bar.querySelector('[data-pro-status-engine]'), null, 'no Engine entry in the bar');
    assert.doesNotMatch(bar.textContent || '', /live/i, 'the bar claims no engine health');
  });
});
