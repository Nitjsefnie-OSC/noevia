'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function mountAgents(d) {
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!globalThis.ResizeObserver) { globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  const shell = { setInspectorOpen() {}, inspectorOpen: true, layout: { preset: 'standard', agentMode: 'briefing', rail: [], agentRail: [] } };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(ShellContext.Provider, { value: shell },
              h(AgentsSurface, null))))))
  );
  await d.settle();
}

test('PR B: Outputs tab renders real /api/agents/outputs list and honest empty state', async () => {
  const baseHandler = (outputs) => (rel) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: outputs.length, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel.startsWith('/api/agents/feed')) return { items: [] };
    if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith('/api/agents/outputs')) return { outputs };
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC' } };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    return {};
  };

  // Real list
  await withDom(server, { hash: '#/agents/outputs', handler: baseHandler([{ id: 'o1', kind: 'briefing', title: 'Daily Brief #1', body: 'All green', createdAt: 1700000000000 }]) }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.q('[data-output-item="o1"]'), { what: 'real output item' });
    assert.match(d.q('[data-output-item="o1"]').textContent, /Daily Brief #1/);
  });

  // Honest empty state
  await withDom(server, { hash: '#/agents/outputs', handler: baseHandler([]) }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.q('[data-outputs-empty]'), { what: 'empty outputs state' });
    assert.match(d.q('[data-outputs-empty]').textContent, /No outputs yet/);
  });
});

test('PR B: Briefing schedule card loads, saves via PUT, and shows error on failure', async () => {
  let saved = { enabled: true, hour: 8, minute: 15, timezone: 'UTC' };
  let failPut = false;
  const puts = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel.startsWith('/api/agents/feed')) return { items: [] };
    if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith('/api/agents/outputs')) return { outputs: [] };
    if (rel.startsWith('/api/agents/briefing/schedule') && method === 'PUT') {
      puts.push(body);
      if (failPut) return new Response(JSON.stringify({ error: 'boom' }), { status: 500, headers: { 'content-type': 'application/json' } });
      saved = { ...saved, ...body };
      return { schedule: saved };
    }
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: saved };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    return {};
  };

  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.q('[data-briefing-schedule]'), { what: 'briefing schedule card' });
    await d.click(d.q('[data-briefing-save]'));
    await d.waitFor(() => d.q('[data-briefing-status="ok"]'), { what: 'saved status' });
    assert.equal(puts.length, 1);

    failPut = true;
    await d.click(d.q('[data-briefing-save]'));
    await d.waitFor(() => d.q('[data-briefing-status="err"]'), { what: 'error status' });
  });
});
