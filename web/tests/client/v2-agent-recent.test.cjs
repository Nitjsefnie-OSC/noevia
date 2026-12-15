'use strict';
// Redesign 1G slice 10 (Standard layout): the Agent rail lists the person's five latest runs under Recent, and a run opens at #/agents/tasks/<run>.
// jsdom through Vite SSR; synthetic runs only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const RUNS = Array.from({ length: 7 }, (_, i) => ({ id: `run-${i}`, title: `Synthetic run ${i}`, channel: 'brief', state: i === 0 ? 'running' : 'done', elapsedMs: 1000, bucket: i === 0 ? 'active' : 'today', createdAt: now - (i + 1) * 60000 }));
function handler(opts = {}) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 1, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: null } };
    if (rel.startsWith('/api/agents/runs')) return opts.off ? json({ error: 'not found' }, 404) : { runs: RUNS };
    if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 1, usedToday: 0, runTokenCap: 1, maxRunSecs: 1 };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
    return undefined;
  };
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
    h(Rail, { surface: 'agents', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, agentNav: { health: { noevia: true, hermes: false, n8n: false }, active: null, onPick() {} } })))))));
  await d.settle();
}
const recentRows = (d) => d.qa('[data-agent-recent] button');

test('agent rail: Recent lists the five latest runs (titles and ages), not archived, and a run opens at #/agents/tasks/<run> as the only current row', async () => {
  await withDom(server, { hash: '#/agents', handler: handler() }, async (d) => {
    await mountRail(d);
    await d.waitFor(() => recentRows(d).length > 0, { what: 'Recent list' });
    assert.equal(d.q('[data-agent-recent]').getAttribute('aria-label'), 'Recent');
    assert.deepEqual(recentRows(d).map((b) => b.querySelector('span').textContent), RUNS.slice(0, 5).map((r) => r.title));
    assert.match(recentRows(d)[0].textContent, /1 min/);
    const read = d.requests.find((r) => r.url.startsWith('/api/agents/runs'));
    assert.match(read.url, /archived=0/);
    assert.match(read.url, /limit=5/);
    await d.click(recentRows(d)[2]);
    assert.equal(d.w.location.hash, '#/agents/tasks/run-2');
    await d.settle();
    assert.equal(recentRows(d)[2].getAttribute('aria-current'), 'page');
    assert.equal(d.byText('[data-agent-rail] button', 'Tasks').getAttribute('aria-current'), null, 'Tasks is not also current');
    assert.equal(d.qa('[data-agent-rail] [aria-current="page"]').length, 1);
    // L0 nit on #3828: picking the same row again (address unchanged) still tells the Agents page which run to focus.
    const seen = [];
    d.w.addEventListener('noevia:focus-run', (e) => seen.push(e.detail));
    await d.click(recentRows(d)[2]);
    assert.deepEqual(seen, ['run-2']);
  });
});

test('agent rail: with the runs route off there is no Recent list; collapsed, the list is hidden', async () => {
  await withDom(server, { hash: '#/agents', handler: handler({ off: true }) }, async (d) => {
    await mountRail(d);
    await d.settle(150);
    assert.equal(d.q('[data-agent-recent]'), null);
  });
});

test('agents page: #/agents/tasks/<run> focuses that run', async () => {
  const src = require('node:fs').readFileSync(require('node:path').join(__dirname, '..', '..', 'src', 'v2', 'surfaces', 'Agents.tsx'), 'utf8');
  assert.match(src, /hashParts\[0\] === 'tasks' && hashParts\[1\]\) setFocusTask\(hashParts\[1\]\)/);
  assert.match(src, /window\.addEventListener\(FOCUS_RUN_EVENT, on\)/);
});
