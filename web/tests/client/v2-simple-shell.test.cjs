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
  if (rel === '/api/channels') return { channels: [] };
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

test('10c + L43: Simple preset has no duplicate second row; Make lives in the single top mode bar and navigates to Make', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: adminHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await mountShell(d);

    const bar = await d.waitFor(() => d.q('[data-slim-menu] [data-mode="make"]') && d.q('[data-slim-menu]'), { what: 'single top mode switch with Make', timeout: 2500 });
    assert.equal(d.q('[data-simple-bar]'), null, 'duplicate second mode bar removed');
    assert.ok(bar.querySelector('[data-mode="classic"]'), 'Chat segment present');
    assert.ok(bar.querySelector('[data-mode="agent"]'), 'Agents segment present for admin');
    assert.ok(bar.querySelector('[data-mode="make"]'), 'Make segment present');

    // Navigate to Make
    await d.click(bar.querySelector('[data-mode="make"]'));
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

    assert.ok(d.q('[data-make-channels]'), 'channels section wired to /api/channels');
  });
});

test('10c + L43: member without Agents access sees Chat and Make in top mode bar, never Agents, with no duplicate second row', async () => {
  const memberHandler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: { agents: false }, features: [] };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler: memberHandler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await mountShell(d);
    const bar = await d.waitFor(() => d.q('[data-slim-menu] [data-mode="make"]') && d.q('[data-slim-menu]'), { what: 'top mode bar for member', timeout: 2500 });
    assert.equal(d.q('[data-simple-bar]'), null, 'no duplicate second mode bar');
    assert.ok(bar.querySelector('[data-mode="classic"]'));
    assert.ok(bar.querySelector('[data-mode="make"]'));
    assert.equal(bar.querySelector('[data-mode="agent"]'), null, 'Agents hidden for member without Agents access');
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
