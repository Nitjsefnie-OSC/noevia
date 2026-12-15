'use strict';
// L41 PR D3: 3-item Agents rail (Everything / Tasks / Make), isolated #Channels with 1:1 backing store,
// server-scoped ?channel= queries, deep-link loading & 5xx error states, Sessions with Show all,
// global mobile Stop all agents, reserved slug guards, aligned feed card width, and standalone AgentsUsageCard.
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
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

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

function makeServer({
  channels = CHANNELS,
  runs = RUNS,
  feed = FEED,
  channelsResponse = null,
  settings = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 1240, runTokenCap: 50000, maxRunSecs: 300 },
  summaryRunning = 1,
} = {}) {
  let chList = channels.map((c) => ({ ...c }));
  const calls = {
    runPosts: [],
    channelCreates: [],
    channelPatches: [],
    channelDeletes: [],
    feedQueries: [],
    runQueries: [],
  };
  const handler = (rel, method, body) => {
    const parsedUrl = new URL(rel, 'http://localhost');
    const p = parsedUrl.pathname;
    if (p === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/agents/summary') {
      return {
        needsYou: 1, unread: 2, running: summaryRunning, since: now - 3600_000,
        away: { finished: 1, outputs: 0, needs: 1, lines: [] },
        agent: { name: 'Noevia agent', status: summaryRunning > 0 ? 'running' : 'idle', last: now - 5000 },
      };
    }
    if (p === '/api/channels' && method === 'GET') {
      if (channelsResponse) return channelsResponse();
      return { channels: chList };
    }
    if (p === '/api/channels' && method === 'POST') {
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
    const patchMatch = /^\/api\/channels\/([^/]+)$/.exec(p);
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
    // Honour ?channel= server-side just like the Rust backend
    if (p === '/api/agents/feed' && method === 'GET') {
      const ch = (parsedUrl.searchParams.get('channel') || '').trim().toLowerCase();
      calls.feedQueries.push(ch || null);
      const filtered = ch ? feed.filter((f) => f.channel === ch) : feed;
      return { items: filtered, next: null };
    }
    if (p === '/api/agents/runs' && method === 'POST') {
      calls.runPosts.push(body);
      return { runId: `r-new-${calls.runPosts.length}` };
    }
    if (p === '/api/agents/runs' && method === 'GET') {
      const ch = (parsedUrl.searchParams.get('channel') || '').trim().toLowerCase();
      calls.runQueries.push(ch || null);
      const filtered = ch ? runs.filter((r) => r.channel === ch) : runs;
      return { runs: filtered };
    }
    if (p === '/api/agents/settings') return settings;
    if (p === '/api/agents/briefing/schedule') return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York', days: [1, 2, 3, 4, 5] } };
    if (p === '/api/agents/schedules' && method === 'GET') return { schedules: [] };
    if (p === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (p === '/api/code/active') return { tasks: [], total: 0 };
    if (p === '/api/code/harnesses') return { harnesses: [] };
    if (p === '/api/usage') {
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
                agentNav: { recent: 'show' },
                onToggle() {}, onSettings() {},
              })))))),
  );
  await d.settle(200);
}

async function mountAgents(d, hash = '#/agents', { isMobile = false } = {}) {
  ensureDomShims(d);
  d.w.location.hash = hash;
  if (isMobile) {
    Object.defineProperty(d.w, 'innerWidth', { value: 390, configurable: true });
    d.w.matchMedia = (q) => ({
      matches: q.includes('max-width') || q.includes('767') || q.includes('768'),
      media: q,
      addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
    });
  }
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
    isMobile, isTablet: false, inspectorOpen: !isMobile, setInspectorOpen() {},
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

test('Agents rail has exact 3 top items (Everything / Tasks / Make), #Channels with anchor active highlight + reserved-slug guard, and Sessions with Show all', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents/channels/OPS', handler }, async (d) => {
    const chMod = await d.ssr('/src/v2/data/agents-channels.ts');
    for (const reserved of ['brief', 'tasks', 'all', 'everything', 'BRIEF']) {
      assert.equal(chMod.isValidChannelName(reserved), false, `reserved slug ${reserved} must be rejected`);
    }
    assert.equal(chMod.isValidChannelName('homelab'), true);

    await d.ssr('/src/v2/i18n/agents/index.ts');
    const parseMod = await d.ssr('/src/v2/data/agents-parse.ts');
    assert.match(parseMod.describeAgentsError(404, 'channel_not_found', 'Channel not found.'), /channel/i);

    await mountRail(d, '#/agents/channels/OPS');
    await d.waitFor(() => d.q('[data-rail-channel="ops"]'), { what: '#ops channel in rail' });

    // Exactly 3 top items: Everything, Tasks, Make
    const topRows = [...d.qa('nav[data-rail-mode] .side-top button, nav[data-rail-mode] [data-rail-list] > .nav-i')]
      .map((b) => b.textContent.trim())
      .filter((t) => t && !/^Search chats/.test(t));
    assert.deepEqual(topRows, ['Everything', 'Tasks', 'Make']);

    // Active #channel link uses <a aria-current="page"> and matches uppercase #/agents/channels/OPS
    const opsLink = d.q('a[data-rail-channel="ops"]');
    assert.ok(opsLink, 'channel row renders an <a> link for .recent:has(a[aria-current="page"])');
    assert.equal(opsLink.getAttribute('aria-current'), 'page', 'uppercase hash matches lowercase channel slug');

    await d.click(d.q('[data-rail-channel="finance"]'));
    assert.equal(d.w.location.hash, '#/agents/channels/finance');

    // Create a new isolated channel inline from the rail + button
    await d.click(d.q('[data-rail-add-channel]'));
    await d.waitFor(() => d.q('[data-rail-channel-form]'), { what: 'inline channel create form' });
    assert.equal(d.q('[data-rail-channel-name]').getAttribute('maxlength'), '40');
    assert.equal(d.q('[data-rail-channel-persona]').getAttribute('maxlength'), '4096');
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

test('channel isolation: server ?channel= queries, feed/turns/composer/persona/Tasks scoping, and global Scheduled note', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents/channels/ops', handler }, async (d) => {
    await mountAgents(d, '#/agents/channels/ops');
    await d.waitFor(() => d.q('[data-channel-header="ops"]'), { what: '#ops header' });
    const feed = d.q('[data-everything-feed]');
    const panel = d.q('[data-tasks-panel]');

    // Server-side ?channel=ops MUST be passed to both /api/agents/feed and /api/agents/runs
    assert.ok(calls.feedQueries.includes('ops'), `expected ?channel=ops on /api/agents/feed, got ${JSON.stringify(calls.feedQueries)}`);
    assert.ok(calls.runQueries.includes('ops'), `expected ?channel=ops on /api/agents/runs, got ${JSON.stringify(calls.runQueries)}`);

    // #ops sees only #ops feed and #ops runs (never #finance!)
    assert.ok(feed.querySelector('[data-feed-id="f-ops"]'), '#ops check-in visible');
    assert.equal(feed.querySelector('[data-feed-id="f-fin"]'), null, '#finance check-in isolated from #ops');
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-ops-1"]'), '#ops run in Tasks panel');
    assert.equal(panel.querySelector('[data-tasks-panel-row="r-fin-1"]'), null, '#finance run isolated from #ops Tasks panel');

    // Scheduled tab inside channel view is explicitly labelled as global
    await d.click(panel.querySelector('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => panel.querySelector('[data-schedules-global-note]'), { what: 'global schedules note in channel view' });
    await d.click(panel.querySelector('[data-tasks-tab="all"]'));

    // Composer placeholder names #ops and sends channel: "ops"
    const box = d.q('textarea#agent-home-draft');
    assert.equal(box.getAttribute('placeholder'), 'Message #ops');
    await d.setValue(box, 'Check storage SMART status');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => calls.runPosts.length === 1, { what: 'channel-scoped task POST' });
    assert.equal(calls.runPosts[0].channel, 'ops');
    await d.waitFor(() => feed.querySelector('[data-feed-card="user"]'), { what: 'user bubble in #ops' });

    // Inline persona edit sends PATCH /api/channels/ch_ops with maxLength=4096
    await d.click(d.q('[data-channel-edit-persona]'));
    assert.equal(d.q('[data-channel-persona-input]').getAttribute('maxlength'), '4096');
    await d.setValue(d.q('[data-channel-persona-input]'), 'Focus on storage and SMART checks.');
    await d.click(d.q('[data-channel-persona-save]'));
    await d.waitFor(() => calls.channelPatches.length === 1, { what: 'PATCH /api/channels/ch_ops' });
    assert.equal(calls.channelPatches[0].id, 'ch_ops');
    assert.equal(calls.channelPatches[0].body.personaPrompt, 'Focus on storage and SMART checks.');

    // Switching to #finance issues server ?channel=finance and never bleeds #ops feed/bubbles/runs
    d.w.location.hash = '#/agents/channels/finance';
    d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange'));
    await d.waitFor(() => d.q('[data-channel-header="finance"]'), { what: '#finance header' });
    await d.waitFor(() => calls.runQueries.includes('finance'), { what: 'server ?channel=finance query' });
    await d.waitFor(() => d.q('[data-feed-id="f-fin"]'), { what: '#finance card visible' });
    assert.equal(d.q('[data-feed-id="f-ops"]'), null, '#ops card never leaks into #finance');
    assert.equal(d.q('[data-feed-card="user"]'), null, '#ops session bubble never bleeds into #finance');
    assert.ok(d.q('[data-tasks-panel-row="r-fin-1"]'), '#finance run in Tasks panel');
    assert.equal(d.q('[data-tasks-panel-row="r-ops-1"]'), null, '#ops run never leaks into #finance');
  });
});

test('deep-link loading guard, /api/channels 5xx error/retry state, and global mobile Stop all agents', async () => {
  // 1. /api/channels 5xx must render an error/retry panel (NEVER "channel isn't here")
  let failChannels = true;
  const { handler: errHandler } = makeServer({
    channelsResponse: () => (failChannels ? json({ error: 'internal error' }, 500) : { channels: CHANNELS }),
  });
  await withDom(server, { role: 'admin', hash: '#/agents/channels/ops', handler: errHandler }, async (d) => {
    await mountAgents(d, '#/agents/channels/ops');
    await d.waitFor(() => d.q('[data-channel-error="ops"]'), { what: '5xx channel error panel' });
    assert.equal(d.q('[data-channel-not-found]'), null, '5xx must NOT misreport channel-not-found');
    assert.equal(d.q('[data-everything-feed]'), null, '5xx must NOT flash unfiltered Everything feed');

    // Retry recovers into #ops cleanly
    failChannels = false;
    await d.click(d.q('[data-channel-retry]'));
    await d.waitFor(() => d.q('[data-channel-header="ops"]'), { what: '#ops recovered after retry' });
  });

  // 2. Mobile Stop all agents stays visible inside #finance even when only another channel has a running task
  const { handler: mobileHandler } = makeServer({
    runs: [{ id: 'r-ops-only', title: 'Ops running task', channel: 'ops', state: 'running', bucket: 'active', elapsedMs: 5000, createdAt: now - 5000, archived: false }],
    summaryRunning: 1,
  });
  await withDom(server, { role: 'admin', hash: '#/agents/channels/finance', handler: mobileHandler }, async (d) => {
    await mountAgents(d, '#/agents/channels/finance', { isMobile: true });
    await d.waitFor(() => d.q('[data-channel-header="finance"]'), { what: '#finance mobile header' });
    await d.waitFor(() => d.q('[data-running-stop]'), { what: 'global Stop all agents button on phone inside #finance' });
  });
});

test('polish: feed cards use w-full (aligned to composer width) and Models > Usage renders standalone AgentsUsageTodayCard', async () => {
  const feedSrc = fs.readFileSync(path.join(V2, 'surfaces', 'EverythingFeed.tsx'), 'utf8');
  assert.doesNotMatch(feedSrc, /max-w-prose/, 'feed cards align to w-full inside max-w-chat instead of narrower max-w-prose');
  const homeSrc = fs.readFileSync(path.join(V2, 'surfaces', 'AgentHome.tsx'), 'utf8');
  assert.doesNotMatch(homeSrc, /data-agent-usage/, 'removed dead details[data-agent-usage] from AgentHome');
  const usageSrc = fs.readFileSync(path.join(V2, 'surfaces', 'AgentsUsageCard.tsx'), 'utf8');
  assert.match(usageSrc, /export function AgentsUsageTodayCard/, 'extracted standalone AgentsUsageTodayCard');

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
