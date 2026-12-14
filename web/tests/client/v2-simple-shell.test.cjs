'use strict';
// Slice 10c (Simple Chat / Tasks / Make real shell):
// - #/make is a real surface in routes.ts and renders MakeSurface with real starter actions + local-preview channels.
// - When layout.preset === "simple", AppShell renders the 3-tab Simple bar (Chat / Tasks / Make) with permission gating.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }] };
const adminHandler = (rel) => {
  if (rel === '/api/workspace') return WS;
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia', status: 'idle', last: null } };
  if (rel === '/api/models') return { models: [] };
  return undefined;
};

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

test('10c: #/make is a known surface in routes.ts', async () => {
  const { parseHash } = await server.ssrLoadModule('/src/v2/shell/routes.ts');
  assert.deepEqual(parseHash('#/make'), { head: 'make', known: true, surface: 'make', rest: [] });
});

test('10c: Simple preset renders 3-tab bar (Chat / Tasks / Make) and navigates to Make with local-preview channels', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: adminHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await mountShell(d);

    const bar = await d.waitFor(() => d.q('[data-simple-bar]'), { what: 'Simple 3-tab bar', timeout: 2500 });
    assert.ok(bar.querySelector('[data-simple-tab="chat"]'), 'Chat tab present');
    assert.ok(bar.querySelector('[data-simple-tab="tasks"]'), 'Tasks tab present for admin');
    assert.ok(bar.querySelector('[data-simple-tab="make"]'), 'Make tab present');

    // Navigate to Make
    await d.click(bar.querySelector('[data-simple-tab="make"]'));
    await d.waitFor(() => d.q('[data-surface="make"]'), { what: 'Make surface mounted', timeout: 3000 });

    // Search filters starter cards
    const search = d.q('[data-make-search]');
    assert.ok(search, 'Make search input present');
    await d.setValue(search, 'zzz-no-match');
    await d.settle(60);
    assert.equal(d.qa('[data-make-card]').length, 0, 'empty state when no cards match');
    await d.setValue(search, '');
    await d.settle(60);
    assert.ok(d.qa('[data-make-card]').length >= 2, 'starter cards restored');

    // Local preview channel add + remove
    const chanInput = d.q('[data-make-channel-input]');
    assert.ok(chanInput, 'channel input present');
    await d.setValue(chanInput, 'Morning notes');
    await d.click(d.q('[data-make-channel-add]'));
    await d.waitFor(() => (d.q('[data-make-channels]')?.textContent || '').includes('Morning notes'), { what: 'local channel added', timeout: 2000 });
  });
});

test('10c: member without Agents access sees Chat and Make in Simple bar, never Tasks', async () => {
  const memberHandler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: { agents: false }, features: [] };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler: memberHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await mountShell(d);
    const bar = await d.waitFor(() => d.q('[data-simple-bar]'), { what: 'Simple bar for member', timeout: 2500 });
    assert.ok(bar.querySelector('[data-simple-tab="chat"]'));
    assert.ok(bar.querySelector('[data-simple-tab="make"]'));
    assert.equal(bar.querySelector('[data-simple-tab="tasks"]'), null, 'Tasks hidden for member without Agents access');
  });
});

test('10c regression: MakeSurface hides spaces, assistants, tasks and diary when unavailable; shows them when enabled; no category chips', async () => {
  // Server without Spaces, Assistants, Agents, or Diary (member)
  const offHandler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: { agents: false }, features: [] };
    if (rel === '/api/spaces' || rel === '/api/specialists') return json({ error: 'not found' }, 404);
    return undefined;
  };
  async function mountMake(d) {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const E = d.React.createElement;
    await d.mount(E(AreasProvider, null, E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(AgentsAvailabilityProvider, null, E(MakeSurface))))));
    await d.settle(150);
  }
  await withDom(server, { role: 'member', hash: '#/make', handler: offHandler }, async (d) => {
    await mountMake(d);
    await d.waitFor(() => d.q('[data-surface="make"]'), { what: 'Make mounted with gated surfaces off', timeout: 3000 });
    await d.settle(120);
    assert.ok(d.q('[data-make-card="chat"]'), 'chat starter visible');
    assert.ok(d.q('[data-make-card="project"]'), 'project starter visible');
    assert.equal(d.q('[data-make-card="spaces"]'), null, 'spaces hidden when spacesAvailable=false');
    assert.equal(d.q('[data-make-card="assistants"]'), null, 'assistants hidden when assistantsAvailable=false');
    assert.equal(d.q('[data-make-card="tasks"]'), null, 'tasks hidden when agents off for member');
    assert.ok(d.q('[data-make-card="diary"]'), 'diary visible when diaryEnabled is not false');
    assert.equal(d.qa('[data-make-cat]').length, 0, 'no misleading Document/Presentation/Design chips');
  });

  // Server with Spaces, Assistants, and Agents enabled
  const onHandler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel === '/api/spaces') return { spaces: [] };
    if (rel === '/api/specialists') return { specialists: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia', status: 'idle', last: null } };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/make', handler: onHandler }, async (d) => {
    await mountMake(d);
    await d.waitFor(() => d.q('[data-make-card="spaces"]'), { what: 'spaces starter shown when available', timeout: 3000 });
    assert.ok(d.q('[data-make-card="assistants"]'), 'assistants starter shown when available');
    assert.ok(d.q('[data-make-card="tasks"]'), 'tasks starter shown when available');
  });
});
