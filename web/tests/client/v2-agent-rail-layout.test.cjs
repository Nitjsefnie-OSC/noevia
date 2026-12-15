'use strict';
// Redesign 1G slice 11: the Agent rail's rows in Settings > Layout (reorder with arrows or drag, show/hide, Recent switch; New task, More in Classic and
// Stop all agents locked), and the rail drawing that saved order. jsdom through Vite SSR; synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const handler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [{ id: 'r1', title: 'Synthetic run', channel: 'brief', state: 'done', elapsedMs: 1, bucket: 'today', createdAt: now - 60000 }] };
  if (rel === '/api/agents/settings') return json({ error: 'not found' }, 404);
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  return undefined;
};

test('model: the Agent rail rows default to the Standard order, and a stored list is made safe', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const m = await d.ssr('/src/v2/shell/layout-model.ts');
    assert.deepEqual(m.DEFAULT_LAYOUT.agentRail.map((e) => e.id), ['tasks', 'workflows', 'machines', 'activity']);
    assert.equal(m.DEFAULT_LAYOUT.agentRecent, 'show');
    const safe = m.normalizeLayout({ agentRail: [{ id: 'activity' }, { id: 'nope' }, { id: 'activity', visible: false }, { id: 'machines', visible: false }], agentRecent: 'weird' });
    assert.deepEqual(safe.agentRail, [{ id: 'activity', visible: true }, { id: 'machines', visible: false }, { id: 'tasks', visible: true }, { id: 'workflows', visible: true }]);
    assert.equal(safe.agentRecent, 'show');
    assert.deepEqual(m.moveAgentRail(safe.agentRail, 'tasks', -1).map((e) => e.id), ['activity', 'tasks', 'machines', 'workflows']);
    assert.equal(m.moveAgentRail(safe.agentRail, 'activity', -1), safe.agentRail, 'the top row cannot move up');
    assert.equal(m.setAgentRailVisible(safe.agentRail, 'tasks', false)[2].visible, false);
  });
});

async function mountRail(d, agentNav) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  await d.mount(h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(TooltipProvider, null,
    h(Rail, { surface: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, agentNav })))))));
  await d.settle();
}
const rowText = (d) => d.qa('[data-agent-rail] > section:first-child button').map((b) => b.textContent.trim());

test('rail: the rows follow the saved order and visibility, New task stays first, and Recent can be switched off', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    const items = [{ id: 'activity', visible: true }, { id: 'machines', visible: false }, { id: 'tasks', visible: true }, { id: 'workflows', visible: true }];
    await mountRail(d, { health: { noevia: true, hermes: true, n8n: true }, active: null, onPick() {}, items, recent: 'hide' });
    await d.waitFor(() => d.q('[data-agent-rail]'), { what: 'agent rail' });
    assert.deepEqual(rowText(d), ['New task', 'Tasks', 'Workflows', 'Hermes']);
    await d.settle(150);
    assert.equal(d.q('[data-agent-recent]'), null, 'Recent is off');
    assert.equal(d.q('[data-agent-rail-more]'), null, 'More in Classic toggle removed');
  });
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d, { health: { noevia: true, hermes: false, n8n: true }, active: null, onPick() {} });
    await d.waitFor(() => d.q('[data-agent-recent] button'), { what: 'Recent by default' });
    assert.deepEqual(rowText(d), ['New task', 'Tasks', 'Workflows', 'Models'], 'no saved layout = the Standard order');
  });
});

test('settings > Layout: the Agent rail list moves rows with the arrows, hides with the switch, turns Recent off and names the locked rows', async () => {
  await withDom(server, { hash: '#/settings/layout', role: 'admin', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    let latest;
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const Host = () => { const l = useLayout(); latest = l.layout; return d.React.createElement(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: l, onResetUi() {} })); };
    await d.mount(d.React.createElement(Host));
    const list = await d.waitFor(() => d.q('ol[data-agent-rail-settings]'), { what: 'Agent rail list' });
    assert.equal(list.getAttribute('aria-label'), 'Agent rail rows');
    const names = () => [...d.q('ol[data-agent-rail-settings]').querySelectorAll('li')].map((li) => li.querySelector('span span').textContent);
    assert.deepEqual(names(), ['Tasks', 'Workflows and Hermes', 'Machines', 'Activity']);
    await d.click(d.q('[data-agent-rail-move="activity:up"]'));
    assert.deepEqual(names(), ['Tasks', 'Workflows and Hermes', 'Activity', 'Machines']);
    assert.deepEqual(latest.agentRail.map((e) => e.id), ['tasks', 'workflows', 'activity', 'machines'], 'saved in the layout');
    assert.equal(d.q('[data-agent-rail-move="tasks:up"]').disabled, true);
    await d.click(d.q('button[role="switch"][aria-label="Show Machines"]'));
    assert.equal(latest.agentRail.find((e) => e.id === 'machines').visible, false);
    const section = list.closest('section') ?? list.parentElement;
    assert.match(section.textContent, /New task, More in Classic and Stop all agents always stay in the rail\./);
    const recentHide = [...section.querySelectorAll('[role="radio"], button')].find((b) => b.textContent.trim() === 'Hide');
    await d.click(recentHide);
    assert.equal(latest.agentRecent, 'hide');
  });
});
