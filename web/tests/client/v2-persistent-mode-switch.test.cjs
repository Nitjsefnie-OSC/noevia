'use strict';
// #3872: Persistent top-level Chat / Agents mode switch on every route and viewport.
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
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!globalThis.ResizeObserver) { globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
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

for (const route of ['#/agents', '#/agents/tasks', '#/chat']) {
  test(`#3872: persistent Chat/Agents switch renders on ${route}`, async () => {
    await withDom(server, { hash: route, handler }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => d.q('[data-mode="agent"]') && d.q('[data-mode="classic"]'), { what: `mode switch on ${route}` });
      const agentBtn = d.q('[data-mode="agent"]');
      const chatBtn = d.q('[data-mode="classic"]');
      assert.ok(agentBtn, `agent switch present on ${route}`);
      assert.ok(chatBtn, `chat switch present on ${route}`);
      const expectAgent = route.startsWith('#/agents');
      assert.equal(agentBtn.getAttribute('aria-pressed'), String(expectAgent));
      assert.equal(chatBtn.getAttribute('aria-pressed'), String(!expectAgent));
    });
  });
}

test('#3872: clicking classic then agent switches route and pressed state', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-mode="classic"]'), { what: 'classic button' });
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/chat', 'clicking Chat switches from #/agents to #/chat');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-pressed'), 'true');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-pressed'), 'false');

    await d.click(d.q('[data-mode="agent"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/agents', 'clicking Agents switches back to #/agents');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-pressed'), 'true');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-pressed'), 'false');
  });
});
