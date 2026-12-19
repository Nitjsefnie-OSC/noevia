'use strict';
// The Agents list of the one rail (L38 PR 3, after redesign 1G slice 09): the primary New task entry, then Workflows while n8n answers, Recent and Stop.
// New task is followed by its own Tasks row (the task list page); there is no Hermes or Models row and no More fold; Chat mode keeps the Chat list. The rail's shared parts are in v2-one-rail-l38.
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
    h(Rail, { surface: 'agents', mode: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, ...props }))))));
  await d.settle();
}

const rowText = (d) => [...d.qa('nav[data-rail-mode] .side-top button, nav[data-rail-mode] [data-rail-list] > div > .nav-i, nav[data-rail-mode] [data-rail-list] > .nav-i')].map((b) => b.textContent.trim()).filter((t) => t && !/^Search chats/.test(t));

test('agents list: exact 3 top items (Everything, Tasks, Make); Hermes and Models are not rows', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d, { agentNav: { health: { noevia: true, hermes: true, n8n: true } } });
    await d.waitFor(() => d.q('[data-rail-list="agents"]'), { what: 'agents list' });
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Make'], 'exact 3 top items: Everything, Tasks, Make');
    const tasks = d.byText('nav[data-rail-mode] button', 'Tasks');
    assert.equal(d.byText('nav[data-rail-mode] button', 'Everything').getAttribute('aria-current'), 'page', 'Everything is current on the Agents home');
    assert.notEqual(tasks.getAttribute('aria-current'), 'page', 'Tasks is not the home page, so it is not current there');
    await d.click(tasks);
    await d.settle(60);
    assert.equal(d.w.location.hash, '#/agents/tasks', 'Tasks opens the task list, a different page from Everything');
    assert.equal(d.byText('nav[data-rail-mode] button', 'Tasks').getAttribute('aria-current'), 'page', 'Tasks is current on the task list');

    await d.click(d.byText('nav button', 'Make'));
    assert.equal(d.w.location.hash, '#/make', 'Make opens #/make');

    await d.click(d.byText('nav button', 'Everything'));
    assert.equal(d.w.location.hash, '#/agents');
  });
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d, { agentNav: { health: { noevia: true, hermes: false, n8n: false } } });
    await d.waitFor(() => d.q('[data-rail-list="agents"]'), { what: 'agents list' });
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Make'], 'same 3 top items regardless of n8n');
  });
});

test('chat mode keeps the chat list', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountRail(d, { surface: 'chat', mode: 'chat' });
    assert.equal(d.q('[data-rail-list="agents"]'), null);
    assert.ok(d.q('[data-rail-list="chat"]'), 'the chat list renders');
    assert.ok(d.byText('nav button', 'New chat'), 'with New chat as the primary entry');
  });
});
