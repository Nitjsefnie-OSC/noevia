'use strict';
// Agent mode's rail (redesign 1G slice 09): the agent's places first (New task, Tasks, Workflows and Hermes only while they answer,
// Activity), then the unchanged Classic list under "More in Classic", so no route is lost. Classic mode keeps the classic rail.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  return undefined;
};

async function mountRail(d, props) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const h = d.React.createElement;
  await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(TooltipProvider, null,
    h(Rail, { surface: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, ...props }))))));
  await d.settle();
}

const rowText = (d) => d.qa('[data-agent-rail] > section:first-child button').map((b) => b.textContent.trim());

test('agent rail: the agent places come first, apps show only while they answer, and every entry goes to an existing route', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    const picked = [];
    await mountRail(d, { agentNav: { health: { noevia: true, hermes: false, n8n: true }, active: null, onPick: (id) => picked.push(id) } });
    await d.waitFor(() => d.q('[data-agent-rail]'), { what: 'agent rail' });
    assert.deepEqual(rowText(d), ['New task', 'Tasks', 'Workflows', 'Models'], 'Hermes is absent while it does not answer');
    const tasks = d.byText('[data-agent-rail] button', 'Tasks');
    assert.equal(d.byText('[data-agent-rail] button', 'New task').getAttribute('aria-current'), 'page', 'New task is current on the Agents home');
    assert.notEqual(tasks.getAttribute('aria-current'), 'page', 'Tasks is not the home page, so it is not current there');
    await d.click(tasks);
    await d.settle(60);
    assert.equal(d.w.location.hash, '#/agents/tasks', 'Tasks opens the task list, a different page from New task');
    assert.equal(d.byText('[data-agent-rail] button', 'Tasks').getAttribute('aria-current'), 'page', 'Tasks is current on the task list');



    await d.click(d.byText('[data-agent-rail] button', 'Workflows'));
    assert.equal(window.location.hash, '#/agents/workflows', 'Workflows opens the native #/agents/workflows surface');

    await d.click(d.byText('[data-agent-rail] button', 'New task'));
    assert.equal(d.w.location.hash, '#/agents');
  });
});


test('classic mode keeps the classic rail', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountRail(d, { surface: 'chat' });
    assert.equal(d.q('[data-agent-rail]'), null);
    assert.ok(d.q('nav section'), 'classic sections render');
  });
});

