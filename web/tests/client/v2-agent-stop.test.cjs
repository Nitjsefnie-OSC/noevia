'use strict';
// Redesign 1G slice 07: the global agent Stop sits in the Agent rail (and at the foot of the phone's Agents menu), outside the customizable Agents layout.
// Stop all is confirmed first and uses POST /api/agents/stop; Resume uses PUT /api/agents/settings. jsdom through Vite SSR; synthetic state only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function world({ settings = true } = {}) {
  const s = { paused: false, calls: [] };
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 2, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: null } };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
    if (rel === '/api/agents/settings') {
      if (!settings) return json({ error: 'not found' }, 404);
      if (method === 'PUT') { s.calls.push(['PUT', body]); s.paused = !!(typeof body === 'string' ? JSON.parse(body || '{}') : body || {}).paused; }
      return { paused: s.paused, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    }
    if (rel === '/api/agents/stop' && method === 'POST') { s.calls.push(['STOP']); s.paused = true; return { ok: true, paused: true, cancelled: 2 }; }
    return undefined;
  };
  return { s, handler };
}

async function mountRail(d) {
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
    h(Rail, { surface: 'agents', mode: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, agentNav: { health: { noevia: true, hermes: false, n8n: false } } })))))));
  await d.settle();
}
const stopRow = (d) => d.byText('[data-agent-stop] button', 'Stop all agents');
const resumeRow = (d) => d.byText('[data-agent-stop] button', 'Resume agents');

test('agent rail: Stop all agents asks first; Cancel sends nothing; Stop all cancels and pauses, then the row offers Resume, which lifts the pause', async () => {
  const { s, handler } = world();
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d);
    await d.waitFor(() => stopRow(d), { what: 'Stop all agents row' });
    assert.equal(d.q('[data-agent-stop]').getAttribute('aria-label'), 'Agent controls');
    assert.ok(stopRow(d).className.includes('text-danger'));
    await d.click(stopRow(d));
    const dialog = await d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'confirmation' });
    assert.match(dialog.textContent, /Stop all agents\?/);
    assert.match(dialog.textContent, /cancelled now and agents stay paused until you resume them/);
    await d.click(d.byText('[role="alertdialog"] button', 'Cancel'));
    await d.settle(100);
    assert.deepEqual(s.calls, [], 'Cancel sends nothing');
    await d.click(stopRow(d));
    await d.click(await d.waitFor(() => d.byText('[role="alertdialog"] button', 'Stop all'), { what: 'confirm' }));
    await d.waitFor(() => resumeRow(d), { what: 'Resume row' });
    assert.deepEqual(s.calls, [['STOP']]);
    assert.equal(d.q('[data-agent-stop] [role="status"]').textContent, 'Stopped. 2 runs cancelled and agents paused.');
    assert.equal(d.q('[data-agent-stop]').dataset.agentStop, 'paused');
    assert.match(resumeRow(d).textContent, /Paused/);
    await d.click(resumeRow(d));
    await d.waitFor(() => stopRow(d), { what: 'Stop row again' });
    assert.deepEqual(s.calls[1][0], 'PUT');
    assert.deepEqual(typeof s.calls[1][1] === 'string' ? JSON.parse(s.calls[1][1]) : s.calls[1][1], { paused: false });
    assert.equal(d.q('[data-agent-stop] [role="status"]').textContent, 'Agents resumed.');
  });
});

test('agent rail: with the agents settings route off (404) there is no Stop row; a stop announced by the Agents page is read at once', async () => {
  const off = world({ settings: false });
  await withDom(server, { hash: '#/agents', handler: off.handler }, async (d) => {
    await mountRail(d);
    await d.settle(150);
    assert.equal(d.q('[data-agent-stop]'), null);
  });
  const { s, handler } = world();
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountRail(d);
    await d.waitFor(() => stopRow(d), { what: 'Stop row' });
    s.paused = true;
    const { AGENTS_CHANGED } = await d.ssr('/src/v2/data/agents-api.ts');
    await d.act(async () => { d.w.dispatchEvent(new d.w.CustomEvent(AGENTS_CHANGED, { detail: 'agents-page' })); });
    await d.waitFor(() => resumeRow(d), { what: 'Resume after the page stopped agents' });
  });
});
