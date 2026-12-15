'use strict';
// L41 PR D4: Plain-English reply routing in Everything, always-ask schedule confirmation cards,
// strict per-channel isolation + mid-run steering, reload persistence, channel-switch loading state,
// and Chat/Diary talk-only boundary guards.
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
    personaPrompt: 'Storage and uptime checks only.', workerLane: 'lane_ch_ops',
  },
  {
    id: 'ch_fin', name: 'finance', createdAt: now - 43_200_000,
    projectId: 'chanproj_ch_fin', memoryNamespace: 'chan:u1:ch_fin',
    personaPrompt: 'Budget tracking only.', workerLane: 'lane_ch_fin',
  },
];

function ensureDomShims(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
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

test('pure model: buildEverythingTimeline merges persisted messages oldest-to-newest, deduplicates turns, and emits steer + schedule-proposal', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { buildEverythingTimeline } = await d.ssr('/src/v2/surfaces/everything-feed-model.ts');
    const base = 1_765_000_000_000;
    const feedItems = [
      { id: 'f1', kind: 'update', channel: 'ops', when: '09:00', title: 'Check-in', body: 'All clear', createdAt: base },
    ];
    const persisted = [
      { id: 'm1', channel: 'ops', role: 'user', body: 'Focus on NVMe first', action: '', runId: 'r1', targetChannel: 'ops', createdAt: base + 1000 },
      { id: 'm2', channel: 'ops', role: 'agent', body: 'Queued', action: 'steer', runId: 'r1', targetChannel: 'ops', createdAt: base + 1001 },
      {
        id: 'm3', channel: '', role: 'agent', body: 'Weekdays at 07:00', action: 'schedule_proposal', createdAt: base + 2000,
        proposal: { kind: 'brief', rule: '0 7 * * 1-5', timezone: 'America/New_York', description: 'Weekdays at 07:00', task: null, nextRunAt: null, nextRun: null, confirm: 'Weekdays at 07:00 (America/New_York): your daily brief.', method: 'rules' },
      },
    ];
    // Duplicate optimistic turn for r1 must be deduplicated against persisted m1/m2
    const turns = [{ id: 't1', prompt: 'Focus on NVMe first', createdAt: base + 1000, runId: 'r1' }];
    const entries = buildEverythingTimeline(feedItems, turns, () => '09:01', persisted);
    assert.deepEqual(entries.map((e) => e.kind), ['feed', 'user', 'agent-steer', 'schedule-proposal']);
    assert.equal(entries[2].showTimestamp, false);
    assert.equal(entries[3].showTimestamp, false);
  });
});

test('Everything schedule reply ALWAYS asks first (0 writes before confirm) and saves only on explicit Confirm', async () => {
  const calls = { replies: [], schedulePosts: [] };
  const persisted = [];
  const handler = (rel, method, body) => {
    const u = new URL(rel, 'http://localhost');
    const p = u.pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/channels') return { channels: CHANNELS };
    if (p === '/api/agents/summary') return { needsYou: 0, unread: 0, running: 0, since: now - 3600_000, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (p === '/api/agents/feed') return { items: [], next: null };
    if (p === '/api/agents/runs' && method === 'GET') return { runs: [] };
    if (p === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (p === '/api/agents/briefing/schedule') return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York', days: [1, 2, 3, 4, 5] } };
    if (p === '/api/agents/schedules' && method === 'GET') return { schedules: [] };
    if (p === '/api/agents/schedules' && method === 'POST') {
      calls.schedulePosts.push(body);
      return { created: true, schedule: { id: 'brief', kind: body.kind, title: 'Daily brief', prompt: '', rule: body.rule, timezone: body.timezone, enabled: true, description: 'Weekdays at 07:00', nextRunAt: now + 3600_000, nextRun: 'Tomorrow 07:00', lastRunAt: null, lastResult: null, origin: 'api', note: null } };
    }
    if (p === '/api/agents/feed/messages' && method === 'GET') {
      const ch = (u.searchParams.get('channel') || '').trim().toLowerCase();
      return { messages: persisted.filter((m) => m.channel === ch) };
    }
    if (p === '/api/agents/feed/reply' && method === 'POST') {
      calls.replies.push(body);
      const proposal = {
        kind: 'brief', task: null, rule: '0 7 * * 1-5', timezone: 'America/New_York',
        description: 'Weekdays at 07:00', nextRunAt: now + 3600_000, nextRun: 'Tomorrow 07:00',
        method: 'rules', needsConfirmation: true,
        confirmation: 'Weekdays at 07:00 (America/New_York): your daily brief.',
      };
      const um = { id: `u_${calls.replies.length}`, channel: '', role: 'user', body: body.text, action: '', createdAt: Date.now() };
      const rm = { id: `a_${calls.replies.length}`, channel: '', role: 'agent', body: proposal.confirmation, action: 'schedule_proposal', proposal, createdAt: Date.now() + 1 };
      persisted.push(um, rm);
      return { action: 'schedule_proposal', needsConfirmation: true, proposal, channel: null, userMessage: um, replyMessage: rm };
    }
    if (p === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (p === '/api/code/active') return { tasks: [], total: 0 };
    if (p === '/api/code/harnesses') return { harnesses: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    const box = await d.waitFor(() => d.q('textarea#agent-home-draft'), { what: 'composer' });

    // 1. Send schedule change -> proposal card shown, ZERO schedule writes yet
    await d.setValue(box, 'Move my brief to weekdays at 7am');
    await d.click(d.q('[data-draft-send]'));
    const card = await d.waitFor(() => d.q('[data-feed-card="schedule-proposal"]'), { what: 'schedule proposal card' });
    assert.equal(calls.replies.length, 1);
    assert.equal(calls.schedulePosts.length, 0, 'must NEVER auto-save a schedule before explicit confirmation');
    assert.match(card.textContent, /Weekdays at 07:00/);

    // 2. Click Confirm schedule -> writes once and shows confirmed badge
    await d.click(card.querySelector('[data-feed-schedule-confirm]'));
    await d.waitFor(() => card.querySelector('[data-feed-schedule-confirmed]'), { what: 'confirmed badge' });
    assert.equal(calls.schedulePosts.length, 1);
    assert.equal(calls.schedulePosts[0].rule, '0 7 * * 1-5');
    assert.equal(calls.schedulePosts[0].kind, 'brief');

    // 3. Send another schedule reply and click Cancel -> zero extra schedule writes
    await d.setValue(box, 'Move my brief to weekdays at 9am');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => d.qa('[data-feed-card="schedule-proposal"]').length === 2, { what: 'second proposal card' });
    const second = d.qa('[data-feed-card="schedule-proposal"]')[1];
    await d.click(second.querySelector('[data-feed-schedule-cancel]'));
    await d.waitFor(() => second.querySelector('[data-feed-schedule-cancelled]'), { what: 'cancelled badge' });
    assert.equal(calls.schedulePosts.length, 1, 'cancelled proposal must not write');
  });
});

test('channel isolation, reload persistence, mid-run steering card, and channel-switch loading state', async () => {
  const persisted = [
    { id: 'fm_ops_0', channel: 'ops', role: 'user', body: 'Initial ops check', action: '', runId: 'r-ops-active', targetChannel: 'ops', createdAt: now - 60_000 },
    { id: 'fm_ops_1', channel: 'ops', role: 'agent', body: 'Started task.', action: 'task', runId: 'r-ops-active', targetChannel: 'ops', createdAt: now - 59_999 },
  ];
  const calls = { replies: [], msgQueries: [] };
  let holdFinanceFeed = null;

  const handler = (rel, method, body) => {
    const u = new URL(rel, 'http://localhost');
    const p = u.pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/channels') return { channels: CHANNELS };
    if (p === '/api/agents/summary') return { needsYou: 0, unread: 0, running: 1, since: now - 3600_000, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: now } };
    if (p === '/api/agents/feed') {
      const ch = (u.searchParams.get('channel') || '').trim().toLowerCase();
      if (ch === 'finance' && holdFinanceFeed) return holdFinanceFeed;
      return { items: [], next: null };
    }
    if (p === '/api/agents/runs' && method === 'GET') {
      const ch = (u.searchParams.get('channel') || '').trim().toLowerCase();
      const all = [{ id: 'r-ops-active', title: 'Ops active run', channel: 'ops', state: 'running', bucket: 'active', elapsedMs: 5000, createdAt: now - 5000, archived: false }];
      return { runs: ch ? all.filter((r) => r.channel === ch) : all };
    }
    if (p === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (p === '/api/agents/briefing/schedule') return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC', days: [1, 2, 3, 4, 5] } };
    if (p === '/api/agents/schedules') return { schedules: [] };
    if (p === '/api/agents/feed/messages' && method === 'GET') {
      const ch = (u.searchParams.get('channel') || '').trim().toLowerCase();
      calls.msgQueries.push(ch || null);
      return { messages: persisted.filter((m) => m.channel === ch) };
    }
    if (p === '/api/agents/feed/reply' && method === 'POST') {
      calls.replies.push(body);
      assert.equal(body.channel, 'ops', 'reply inside #ops must send channel: ops');
      const um = { id: 'fm_ops_2', channel: 'ops', role: 'user', body: body.text, action: '', runId: 'r-ops-active', targetChannel: 'ops', createdAt: Date.now() };
      const rm = { id: 'fm_ops_3', channel: 'ops', role: 'agent', body: 'Queued your update for the active run.', action: 'steer', runId: 'r-ops-active', targetChannel: 'ops', createdAt: Date.now() + 1 };
      persisted.push(um, rm);
      return { action: 'steer', runId: 'r-ops-active', steerId: 'st_1', channel: 'ops', userMessage: um, replyMessage: rm };
    }
    if (p === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (p === '/api/code/active') return { tasks: [], total: 0 };
    if (p === '/api/code/harnesses') return { harnesses: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/agents/channels/ops', handler }, async (d) => {
    await mountAgents(d, '#/agents/channels/ops');
    await d.waitFor(() => d.q('[data-channel-header="ops"]'), { what: '#ops header' });
    // Persisted message loaded on mount via GET /api/agents/feed/messages?channel=ops
    await d.waitFor(() => d.q('[data-feed-card="user"]'), { what: 'persisted #ops message' });
    assert.match(d.q('[data-feed-card="user"]').textContent, /Initial ops check/);
    assert.ok(calls.msgQueries.includes('ops'));

    // Reply inside #ops even mentioning #finance stays strictly in #ops and renders steer card
    await d.setValue(d.q('textarea#agent-home-draft'), 'Focus on NVMe instead of #finance');
    await d.click(d.q('[data-draft-send]'));
    const steerCard = await d.waitFor(() => d.q('[data-feed-card="agent-steer"]'), { what: 'agent steer card' });
    assert.ok(steerCard.querySelector('[data-draft-open-task]'), 'steer card links to active run');

    // Delta LOW 3: switching to #finance while feed fetch is pending shows loading state (NOT empty placeholder)
    let releaseFinance;
    holdFinanceFeed = new Promise((resolve) => { releaseFinance = () => resolve({ items: [], next: null }); });
    d.w.location.hash = '#/agents/channels/finance';
    d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange'));
    await d.waitFor(() => d.q('[data-channel-header="finance"]'), { what: '#finance header' });
    await d.waitFor(() => d.q('[data-feed-loading]'), { what: 'channel switch loading state' });
    assert.equal(d.q('[data-everything-empty]'), null, 'must NOT flash empty placeholder while loading new channel');
    assert.equal(d.q('[data-feed-card="user"]'), null, '#ops messages never bleed into #finance');

    releaseFinance();
    await d.waitFor(() => d.q('[data-everything-empty]'), { what: '#finance empty state after load completes' });
  });
});

test('boundary guard: Chat and Diary remain talk-only with no agent feed-reply imports', () => {
  const chatSrc = fs.readFileSync(path.join(V2, 'surfaces', 'Chat.tsx'), 'utf8');
  const diarySrc = fs.readFileSync(path.join(V2, 'surfaces', 'Diary.tsx'), 'utf8');
  assert.doesNotMatch(chatSrc, /agents-feed-reply|sendFeedReply/, 'Chat must stay talk-only');
  assert.doesNotMatch(diarySrc, /agents-feed-reply|sendFeedReply/, 'Diary must stay talk-only');
});
