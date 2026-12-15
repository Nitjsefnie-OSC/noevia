'use strict';
// L41 PR D3: 3-item Agents rail (Everything / Tasks / Make), isolated #Channels with 1:1 backing store,
// Sessions list with Show all, cross-channel isolation in EverythingFeed + TasksPanel,
// aligned feed card width (w-full matching bare composer max-w-chat), and Usage today reachable in Models > Usage.
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const now = Date.now();

const CHANNELS = [
  {
    id: 'ch_ops', name: 'ops', createdAt: now - 86_400_000,
    projectId: 'chanproj_ch_ops', memoryNamespace: 'chan:u1:ch_ops',
    personaPrompt: 'Monitor infrastructure and backup health only.', workerLane: 'lane_ch_ops',
  },
  {
    id: 'ch_fin', name: 'finance', createdAt: now - 43_200_000,
    projectId: 'chanproj_ch_fin', memoryNamespace: 'chan:u1:ch_fin',
    personaPrompt: 'Review budgets and invoices only.', workerLane: 'lane_ch_fin',
  },
];

const RUNS = [
  { id: 'r-ops-1', title: 'Check disk usage', channel: 'ops', state: 'running', bucket: 'active', elapsedMs: 12_000, createdAt: now - 12_000, archived: false },
  { id: 'r-fin-1', title: 'Audit monthly spend', channel: 'finance', state: 'needs-input', bucket: 'needs-you', elapsedMs: 30_000, createdAt: now - 30_000, archived: false },
  { id: 'r-gen-1', title: 'Morning brief', channel: 'brief', state: 'done', bucket: 'finished', elapsedMs: 8_000, createdAt: now - 60_000, archived: false },
  { id: 'r-gen-2', title: 'Run 4', channel: 'tasks', state: 'done', bucket: 'finished', elapsedMs: 2_000, createdAt: now - 120_000, archived: false },
  { id: 'r-gen-3', title: 'Run 5', channel: 'tasks', state: 'done', bucket: 'finished', elapsedMs: 2_000, createdAt: now - 180_000, archived: false },
  { id: 'r-gen-4', title: 'Run 6 (older session)', channel: 'tasks', state: 'done', bucket: 'finished', elapsedMs: 2_000, createdAt: now - 240_000, archived: false },
];

const FEED = [
  {
    id: 'f-ops', kind: 'update', runId: 'r-ops-1', channel: 'ops', createdAt: now - 10_000,
    title: 'Ops disk check', body: 'Storage pool healthy at 42%.', links: [{ id: 'r-ops-1', title: 'Check disk usage', state: 'running' }],
    readAt: null, dismissedAt: null,
  },
  {
    id: 'f-fin', kind: 'approval', runId: 'r-fin-1', channel: 'finance', createdAt: now - 25_000,
    title: 'Approve invoice export', agent: 'Noevia agent', action: 'export-csv',
    detail: 'Export synthetic monthly ledger.', approval: { id: 'ap-fin', state: 'open' },
    links: [], readAt: null, dismissedAt: null,
  },
];

function makeServer({ channels = CHANNELS, runs = RUNS, feed = FEED, settings = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 1240, runTokenCap: 50000, maxRunSecs: 300 } } = {}) {
  let chList = channels.map((c) => ({ ...c }));
  const calls = { runPosts: [], channelCreates: [], channelPatches: [], channelDeletes: [] };
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel.startsWith('/api/agents/summary')) {
      return { needsYou: 1, unread: 2, running: 1, since: now - 3600_000, away: { finished: 1, outputs: 0, needs: 1, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: now - 5000 } };
    }
    if (rel === '/api/channels' && method === 'GET') return { channels: chList };
    if (rel === '/api/channels' && method === 'POST') {
      calls.channelCreates.push(body);
      const id = `ch_new_${chList.length + 1}`;
      const created = {
        id, name: body.name, createdAt: Date.now(),
        projectId: `chanproj_${id}`, memoryNamespace: `chan:u1:${id}`,
        personaPrompt: body.personaPrompt || '', workerLane: `lane_${id}`,
      };
      chList = [...chList, created];
      return { channel: created };
    }
    const patchMatch = /^\/api\/channels\/([^/]+)$/.exec(rel);
    if (patchMatch && method === 'PATCH') {
      calls.channelPatches.push({ id: patchMatch[1], body });
      chList = chList.map((c) => (c.id === patchMatch[1] ? { ...c, personaPrompt: body.personaPrompt || '' } : c));
      return { channel: chList.find((c) => c.id === patchMatch[1]) };
    }
    if (patchMatch && method === 'DELETE') {
      calls.channelDeletes.push(patchMatch[1]);
      chList = chList.filter((c) => c.id !== patchMatch[1]);
      return { deleted: true };
    }
    if (rel.startsWith('/api/agents/feed')) return { items: feed, next: null };
    if (rel === '/api/agents/runs' && method === 'POST') {
      calls.runPosts.push(body);
      return { runId: `r-new-${calls.runPosts.length}` };
    }
    if (rel.startsWith('/api/agents/runs') && method === 'GET') return { runs };
    if (rel === '/api/agents/settings') return settings;
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York', days: [1, 2, 3, 4, 5] } };
    if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [], total: 0 };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    if (rel.startsWith('/api/usage')) {
      return {
        allTime: { replies: 10, input: 1000, output: 500 },
        last7: { replies: 5, input: 500, output: 250 },
        last30: { replies: 10, input: 1000, output: 500 },
        activeDays: 3, currentStreak: 2, longestStreak: 3,
        days: [], hours: Array(24).fill(0), models: [], tools: [], timeZone: 'UTC',
      };
    }
    return undefined;
  };
  return { handler, calls };
}

function ensureDomShims(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
}

async function mountRail(d, hash = '#/agents') {
  ensureDomShims(d);
  d.w.location.hash = hash;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const h = d.React.createElement;
  await d.mount(
    h(AgentsAvailabilityOverride, { value: { available: true, settled: true } },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(TooltipProvider, null,
              h(Rail, {
                surface: 'agents', mode: 'agents', collapsed: false,
                rail: DEFAULT_LAYOUT.rail,
                agentNav: { health: { noevia: true, hermes: true, n8n: true } },
                onToggle() {}, onSettings() {},
              })))))),
  );
  await d.settle(200);
}

async function mountAgents(d, hash = '#/agents') {
  ensureDomShims(d);
  d.w.location.hash = hash;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const shell = {
    isMobile: false, isTablet: false, inspectorOpen: true, setInspectorOpen() {},
    openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {},
  };
  const h = d.React.createElement;
  await d.mount(
    h(AgentsAvailabilityOverride, { value: { available: true, settled: true } },
      h(ShellContext.Provider, { value: shell },
        h(TooltipProvider, null,
          h(UnfinishedProvider, null,
            h(AreasProvider, null,
              h(ActiveTasksProvider, null, h(AgentsSurface))))))),
  );
  await d.settle(200);
}

test('Agents rail has exact 3 top items (Everything / Tasks / Make), #Channels with create, and Sessions with Show all', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountRail(d, '#/agents');
    await d.waitFor(() => d.q('[data-rail-channel="ops"]'), { what: '#ops channel in rail' });

    // Exactly 3 top items: Everything, Tasks, Make
    const topRows = [...d.qa('nav[data-rail-mode] .side-top button, nav[data-rail-mode] [data-rail-list] > .nav-i')]
      .map((b) => b.textContent.trim())
      .filter((t) => t && !/^Search chats/.test(t));
    assert.deepEqual(topRows, ['Everything', 'Tasks', 'Make']);

    // #Channels listed in rail and clicking opens #/agents/channels/<slug>
    assert.ok(d.q('[data-rail-channel="ops"]'));
    assert.ok(d.q('[data-rail-channel="finance"]'));
    await d.click(d.q('[data-rail-channel="ops"]'));
    assert.equal(d.w.location.hash, '#/agents/channels/ops');

    // Create a new isolated channel inline from the rail + button
    await d.click(d.q('[data-rail-add-channel]'));
    await d.waitFor(() => d.q('[data-rail-channel-form]'), { what: 'inline channel create form' });
    await d.setValue(d.q('[data-rail-channel-name]'), 'homelab');
    await d.setValue(d.q('[data-rail-channel-persona]'), 'Home server checks only.');
    await d.click(d.q('[data-rail-channel-submit]'));
    await d.waitFor(() => calls.channelCreates.length === 1, { what: 'POST /api/channels' });
    assert.deepEqual(calls.channelCreates[0], { name: 'homelab', personaPrompt: 'Home server checks only.' });
    assert.equal(d.w.location.hash, '#/agents/channels/homelab');

    // Sessions list shows 5 runs initially and reveals the 6th on Show all
    const sessions = await d.waitFor(() => d.q('[data-agent-sessions]'), { what: 'Sessions section' });
    assert.equal(sessions.querySelectorAll('[data-recent-run]').length, 5);
    await d.click(sessions.querySelector('[data-sessions-show-all]'));
    await d.settle(50);
    assert.equal(sessions.querySelectorAll('[data-recent-run]').length, 6);
  });
});

test('channel isolation: #ops and #finance strictly scope feed, session turns, composer dispatch, persona edit, and Tasks panel', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents/channels/ops', handler }, async (d) => {
    await mountAgents(d, '#/agents/channels/ops');
    await d.waitFor(() => d.q('[data-channel-header="ops"]'), { what: '#ops header' });
    const feed = d.q('[data-everything-feed]');
    const panel = d.q('[data-tasks-panel]');

    // #ops sees only #ops feed and #ops runs (never #finance!)
    assert.ok(feed.querySelector('[data-feed-id="f-ops"]'), '#ops check-in visible');
    assert.equal(feed.querySelector('[data-feed-id="f-fin"]'), null, '#finance check-in isolated from #ops');
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-ops-1"]'), '#ops run in Tasks panel');
    assert.equal(panel.querySelector('[data-tasks-panel-row="r-fin-1"]'), null, '#finance run isolated from #ops Tasks panel');

    // Composer placeholder names #ops and sends channel: "ops"
    const box = d.q('textarea#agent-home-draft');
    assert.equal(box.getAttribute('placeholder'), 'Message #ops');
    await d.setValue(box, 'Check storage SMART status');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => calls.runPosts.length === 1, { what: 'channel-scoped task POST' });
    assert.equal(calls.runPosts[0].channel, 'ops');
    await d.waitFor(() => feed.querySelector('[data-feed-card="user"]'), { what: 'user bubble in #ops' });

    // Inline persona edit sends PATCH /api/channels/ch_ops
    await d.click(d.q('[data-channel-edit-persona]'));
    await d.setValue(d.q('[data-channel-persona-input]'), 'Focus on storage and SMART checks.');
    await d.click(d.q('[data-channel-persona-save]'));
    await d.waitFor(() => calls.channelPatches.length === 1, { what: 'PATCH /api/channels/ch_ops' });
    assert.equal(calls.channelPatches[0].id, 'ch_ops');
    assert.equal(calls.channelPatches[0].body.personaPrompt, 'Focus on storage and SMART checks.');

    // Switching to #finance never bleeds #ops feed, #ops local user bubble, or #ops runs
    d.w.location.hash = '#/agents/channels/finance';
    d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange'));
    await d.waitFor(() => d.q('[data-channel-header="finance"]'), { what: '#finance header' });
    assert.ok(d.q('[data-feed-id="f-fin"]'), '#finance card visible');
    assert.equal(d.q('[data-feed-id="f-ops"]'), null, '#ops card never leaks into #finance');
    assert.equal(d.q('[data-feed-card="user"]'), null, '#ops session bubble never bleeds into #finance');
    assert.ok(d.q('[data-tasks-panel-row="r-fin-1"]'), '#finance run in Tasks panel');
    assert.equal(d.q('[data-tasks-panel-row="r-ops-1"]'), null, '#ops run never leaks into #finance');
  });
});

test('polish: feed cards use w-full (aligned to composer width) and Models > Usage renders Agents Usage today with zero data-agent-usage links left', async () => {
  const feedSrc = fs.readFileSync(path.join(V2, 'surfaces', 'EverythingFeed.tsx'), 'utf8');
  assert.doesNotMatch(feedSrc, /max-w-prose/, 'feed cards align to w-full inside max-w-chat instead of narrower max-w-prose');
  const homeSrc = fs.readFileSync(path.join(V2, 'surfaces', 'AgentHome.tsx'), 'utf8');
  assert.doesNotMatch(homeSrc, /data-agent-usage/, 'removed dead details[data-agent-usage] from AgentHome');

  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    ensureDomShims(d);
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { Usage } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    await d.mount(h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(Usage, { isAdmin: true })));
    const card = await d.waitFor(() => d.q('[data-models-agent-usage]'), { what: 'Agents Usage today card in Models > Usage' });
    assert.match(card.textContent, /Usage today/);
    assert.match(card.textContent, /1,240 of 300,000 tokens today/);
  });
});
