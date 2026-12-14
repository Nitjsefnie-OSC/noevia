'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: true, engineView: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel.startsWith('/api/agents/feed')) return { items: [] };
  if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  if (rel.startsWith('/api/projects')) return { projects: [] };
  if (rel.startsWith('/api/health')) return { inferenceUp: true, diaryUp: false };
  if (rel.startsWith('/api/model-library')) return { models: [] };
  if (rel.startsWith('/api/models')) return { data: [] };
  return {};
};

async function mountShell(d) {
  if (!globalThis.DOMRect) {
    globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } };
  }
  if (!globalThis.ResizeObserver) {
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  }
  if (!globalThis.window.ResizeObserver) {
    globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  }
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(AppShell, null)))))
  );
  await d.settle();
}

test('PR A: no duplicate Stop all, no duplicate Activity/Agents/Engine in rail', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    const doc = globalThis.document;
    assert.equal(doc.querySelector('[data-agent-action="danger"]'), null, 'AgentHome must not duplicate Stop all');
    assert.equal(doc.querySelector('[data-agent-tab="activity"]'), null, 'mobile bar must not duplicate Activity');
    const moreFold = doc.querySelector('#rail-more');
    if (moreFold) {
      const labels = Array.from(moreFold.querySelectorAll('button')).map((b) => (b.textContent || '').trim());
      assert.equal(labels.includes('Agents'), false, 'More fold must not duplicate Agents');
      assert.equal(labels.includes('Engine'), false, 'More fold must not duplicate Engine');
    }
  });
});

test('PR A: #/ai deep link routes to Engine surface', async () => {
  await withDom(server, { hash: '#/ai', handler }, async (d) => {
    await mountShell(d);
    const doc = globalThis.document;
    assert.equal(doc.querySelector('[data-ai-surface]'), null, '#/ai should route to Engine');
  });
});
