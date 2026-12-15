'use strict';
// Agents sidebar settings in Settings > Layout (Sessions show/hide toggle; Everything, Tasks, Make, Channels and Stop all agents locked),
// with zero dead/no-op Workflows controls. jsdom through Vite SSR; synthetic data only.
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
  if (rel === '/api/channels') return { channels: [] };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  return undefined;
};

test('model: the Agent rail rows default to the Standard order, and a stored list is made safe', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const m = await d.ssr('/src/v2/shell/layout-model.ts');
    assert.deepEqual(m.DEFAULT_LAYOUT.agentRail.map((e) => e.id), ['workflows'], 'stored layout model remains backwards compatible');
    assert.equal(m.DEFAULT_LAYOUT.agentRecent, 'show');
    const safe = m.normalizeLayout({ agentRail: [{ id: 'activity' }, { id: 'nope' }, { id: 'machines', visible: false }, { id: 'workflows', visible: false }], agentRecent: 'weird' });
    assert.deepEqual(safe.agentRail, [{ id: 'workflows', visible: false }], 'rows an earlier rail had are dropped from a saved layout');
    assert.equal(safe.agentRecent, 'show');
    assert.equal(m.moveAgentRail(safe.agentRail, 'workflows', -1), safe.agentRail, 'the top row cannot move up');
    assert.equal(m.setAgentRailVisible(safe.agentRail, 'workflows', true)[0].visible, true);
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
    h(Rail, { surface: 'agents', mode: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, agentNav })))))));
  await d.settle();
}
const rowText = (d) => [...d.qa('nav[data-rail-mode] .side-top button, nav[data-rail-mode] [data-rail-list] > div > .nav-i, nav[data-rail-mode] [data-rail-list] > .nav-i')].map((b) => b.textContent.trim()).filter((t) => t && !/^Search chats/.test(t));

test('rail: Everything, Tasks and Make stay at the top, and Sessions can be switched off', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d, { recent: 'hide' });
    await d.waitFor(() => d.q('[data-rail-list="agents"]'), { what: 'agent rail' });
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Make'], 'exact 3 top items');
    await d.settle(150);
    assert.equal(d.q('[data-agent-recent]'), null, 'Sessions is off');
    assert.equal(d.q('[data-agent-rail-more]'), null, 'no More fold');
  });
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d, { recent: 'show' });
    await d.waitFor(() => d.q('[data-agent-recent] button'), { what: 'Sessions by default' });
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Make'], 'exact 3 top items by default');
  });
});

test('settings > Layout: exposes only the live Sessions toggle (no dead Workflows switch/reorder) and names the locked Agents rows', async () => {
  await withDom(server, { hash: '#/settings/layout', role: 'admin', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    let latest;
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const Host = () => { const l = useLayout(); latest = l.layout; return d.React.createElement(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: l, onResetUi() {} })); };
    await d.mount(d.React.createElement(Host));
    const block = await d.waitFor(() => d.q('[data-agent-rail-settings]'), { what: 'Agent rail settings' });
    assert.equal(d.q('[data-agent-rail-move="workflows:up"]'), null, 'no dead Workflows reorder buttons');
    assert.equal(d.q('button[role="switch"][aria-label="Show Workflows"]'), null, 'no dead Workflows toggle');
    assert.match(block.textContent, /Everything, Tasks, Make, Channels and Stop all agents always stay in the Agents sidebar\./);
    const sessionsHide = [...block.querySelectorAll('[role="radio"], button')].find((b) => b.textContent.trim() === 'Hide');
    await d.click(sessionsHide);
    assert.equal(latest.agentRecent, 'hide');
  });
});
