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

test('pure model: buildEverythingTimeline & mergeFeedMessages order chronologically, deduplicate turns, and preserve newly sent messages', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { buildEverythingTimeline } = await d.ssr('/src/v2/surfaces/everything-feed-model.ts');
    const { mergeFeedMessages } = await d.ssr('/src/v2/data/agents-feed-reply.ts');
    const base = 1_765_000_000_000;
    const feedItems = [
      { id: 'f1', kind: 'update', channel: 'ops', when: '09:00', title: 'Check-in', body: 'All clear', createdAt: base },
    ];
    const persisted = [
      { id: 'm1', channel: 'ops', role: 'user', body: 'Focus on NVMe first', action: '', runId: 'r1', targetChannel: 'ops', createdAt: base + 1000 },
      { id: 'm2', channel: 'ops', role: 'agent', body: 'Queued', action: 'steer', runId: 'r1', targetChannel: 'ops', createdAt: base + 1001 },
      { id: 'm2b', channel: 'ops', role: 'agent', body: 'Already finishing.', action: 'steer_unavailable', runId: 'r1', targetChannel: 'ops', createdAt: base + 1500 },
      {
        id: 'm3', channel: '', role: 'agent', body: 'Weekdays at 7:00 AM EST', action: 'schedule_proposal', createdAt: base + 2000,
        proposal: { id: 'sp_1', status: 'pending', kind: 'brief', rule: '0 7 * * 1-5', timezone: 'America/New_York', description: 'Weekdays at 07:00', task: null, nextRunAt: null, nextRun: null, confirm: 'Weekdays at 7:00 AM EST: your daily brief.', localConfirmation: 'Weekdays at 7:00 AM EST: your daily brief.', method: 'rules' },
      },
    ];
    // Duplicate optimistic turn for r1 must be deduplicated against persisted m1/m2
    const turns = [{ id: 't1', prompt: 'Focus on NVMe first', createdAt: base + 1000, runId: 'r1' }];
    const entries = buildEverythingTimeline(feedItems, turns, () => '09:01', persisted);
    assert.deepEqual(entries.map((e) => e.kind), ['feed', 'user', 'agent-steer', 'agent-steer', 'schedule-proposal']);
    assert.equal(entries[2].steerable, true);
    assert.equal(entries[3].steerable, false);
    assert.equal(entries[2].showTimestamp, false);
    assert.equal(entries[4].showTimestamp, false);

    // mergeFeedMessages keeps freshly-sent local messages when a stale older GET resolves later
    const existing = [persisted[0], persisted[1], { ...persisted[3], proposal: { ...persisted[3].proposal, status: 'cancelled' } }];
    const staleServer = [{ ...persisted[0] }, { ...persisted[3] }]; // stale server still says pending!
    const merged = mergeFeedMessages(existing, staleServer);
    assert.deepEqual(merged.map((m) => m.id), ['m1', 'm2', 'm3']);
    assert.equal(merged[2].proposal.status, 'cancelled', 'stale pending GET must never revert a cancelled proposal');
  });
});

test('Everything schedule proposal: asks first, double-click guarded, failure leaves no fake success, and state persists across reload', async () => {
  const calls = { replies: [], confirms: [], cancels: [], legacySchedules: [] };
  const persisted = [];
  let failNextConfirm = true;
  let holdConfirm = null;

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
      calls.legacySchedules.push(body);
      return new Response(
        JSON.stringify({ error: 'you already have a daily brief schedule; edit it instead', code: 'brief_exists' }),
        { status: 409, headers: { 'content-type': 'application/json' } },
      );
    }
    if (p === '/api/agents/feed/messages' && method === 'GET') {
      const ch = (u.searchParams.get('channel') || '').trim().toLowerCase();
      return { messages: persisted.filter((m) => m.channel === ch) };
    }
    if (p === '/api/agents/feed/reply' && method === 'POST') {
      calls.replies.push(body);
      const pid = `sp_${calls.replies.length}`;
      const proposal = {
        id: pid, status: 'pending',
        kind: 'brief', task: null, rule: '0 7 * * 1-5', timezone: 'America/New_York',
        description: 'Weekdays at 07:00', nextRunAt: now + 3600_000, nextRun: 'Wed 16 Dec 2026, 7:00 AM EST',
        method: 'rules', needsConfirmation: true,
        confirmation: 'Weekdays at 7:00 AM EST: your daily brief.',
        localConfirmation: 'Weekdays at 7:00 AM EST: your daily brief.',
      };
      const um = { id: `u_${calls.replies.length}`, channel: '', role: 'user', body: body.text, action: '', createdAt: Date.now() };
      const rm = { id: `a_${calls.replies.length}`, channel: '', role: 'agent', body: proposal.localConfirmation, action: 'schedule_proposal', proposal, createdAt: Date.now() + 1 };
      persisted.push(um, rm);
      return { action: 'schedule_proposal', needsConfirmation: true, proposalId: pid, proposal, channel: null, userMessage: um, replyMessage: rm };
    }
    let m;
    if ((m = /^\/api\/agents\/feed\/proposals\/([^/]+)\/confirm$/.exec(p)) && method === 'POST') {
      calls.confirms.push(m[1]);
      if (failNextConfirm) {
        failNextConfirm = false;
        return new Response(
          JSON.stringify({ error: 'Schedule store temporarily unavailable.' }),
          { status: 500, headers: { 'content-type': 'application/json' } },
        );
      }
      const finish = () => {
        const msg = persisted.find((x) => x.proposal && x.proposal.id === m[1]);
        if (msg) msg.proposal = { ...msg.proposal, status: 'confirmed', scheduleId: 'brief' };
        return { ok: true, proposalId: m[1], status: 'confirmed', schedule: { id: 'brief', kind: 'brief', rule: '0 7 * * 1-5', timezone: 'America/New_York' } };
      };
      if (holdConfirm) return holdConfirm.then(finish);
      return finish();
    }
    if ((m = /^\/api\/agents\/feed\/proposals\/([^/]+)\/cancel$/.exec(p)) && method === 'POST') {
      calls.cancels.push(m[1]);
      const msg = persisted.find((x) => x.proposal && x.proposal.id === m[1]);
      if (msg) msg.proposal = { ...msg.proposal, status: 'cancelled' };
      return { ok: true, proposalId: m[1], status: 'cancelled' };
    }
    if (p === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (p === '/api/code/active') return { tasks: [], total: 0 };
    if (p === '/api/code/harnesses') return { harnesses: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    const box = await d.waitFor(() => d.q('textarea#agent-home-draft'), { what: 'composer' });

    // 1. Send schedule change -> proposal card shown in local Eastern time, ZERO confirm calls yet
    await d.setValue(box, 'Move my brief to weekdays at 7am');
    await d.click(d.q('[data-draft-send]'));
    const card = await d.waitFor(() => d.q('[data-feed-card="schedule-proposal"]'), { what: 'schedule proposal card' });
    assert.equal(calls.replies.length, 1);
    assert.equal(calls.confirms.length, 0, 'must NEVER confirm before explicit click');
    assert.match(card.textContent, /Weekdays at 7:00 AM EST/);
    assert.doesNotMatch(card.textContent, /\(UTC\)/);

    // 2. First Confirm fails (500) -> error shown, NO fake confirmed badge, buttons stay present!
    await d.click(card.querySelector('[data-feed-schedule-confirm]'));
    await d.waitFor(() => card.querySelector('[role="alert"]'), { what: 'confirm error alert' });
    assert.equal(card.querySelector('[data-feed-schedule-confirmed]'), null, 'failure must leave NO fake confirmed badge');
    assert.ok(card.querySelector('[data-feed-schedule-confirm]'), 'Confirm button stays available to retry');
    assert.equal(calls.confirms.length, 1);

    // 3. Double-click Confirm within one tick -> synchronous ref guard suppresses second POST!
    let releaseConfirm;
    holdConfirm = new Promise((resolve) => { releaseConfirm = resolve; });
    const btn = card.querySelector('[data-feed-schedule-confirm]');
    btn.click();
    btn.click();
    await d.settle(50);
    assert.equal(calls.confirms.length, 2, 'synchronous double-click must send only 1 additional confirm POST (total 2 incl. initial failure)');
    releaseConfirm();
    holdConfirm = null;
    await d.waitFor(() => card.querySelector('[data-feed-schedule-confirmed]'), { what: 'confirmed badge after retry' });
    assert.equal(calls.legacySchedules.length, 0, 'proposal confirm must use server-side proposal endpoint, not legacy POST /schedules');

    // 4. Send second proposal and Cancel -> server-persisted cancel endpoint called
    await d.setValue(box, 'Move my brief to weekdays at 9am');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => d.qa('[data-feed-card="schedule-proposal"]').length === 2, { what: 'second proposal card' });
    const second = d.qa('[data-feed-card="schedule-proposal"]')[1];
    await d.click(second.querySelector('[data-feed-schedule-cancel]'));
    await d.waitFor(() => second.querySelector('[data-feed-schedule-cancelled]'), { what: 'cancelled badge' });
    assert.equal(calls.cancels.length, 1);

    // 5. Unmount & remount (simulating full page reload) -> BOTH confirmed and cancelled states persist!
    await mountAgents(d, '#/agents');
    await d.waitFor(() => d.qa('[data-feed-card="schedule-proposal"]').length === 2, { what: 'reloaded proposal cards' });
    const reloaded = d.qa('[data-feed-card="schedule-proposal"]');
    assert.ok(reloaded[0].querySelector('[data-feed-schedule-confirmed]'), 'confirmed state must persist across reload');
    assert.equal(reloaded[0].querySelector('[data-feed-schedule-confirm]'), null);
    assert.ok(reloaded[1].querySelector('[data-feed-schedule-cancelled]'), 'cancelled state must persist across reload');
    assert.equal(reloaded[1].querySelector('[data-feed-schedule-cancel]'), null);
  });
});

test('sendFeedReply: 404 channel_not_found throws directly and never falls back to startTaskRun; steer_unavailable renders honestly', async () => {
  const runPosts = [];
  const handler = (rel, method, body) => {
    const u = new URL(rel, 'http://localhost');
    const p = u.pathname;
    if (p === '/api/agents/runs' && method === 'POST') {
      runPosts.push(body);
      return { runId: 'fallback_should_not_happen' };
    }
    if (p === '/api/agents/feed/reply' && method === 'POST') {
      if (body.channel === 'deleted_ch') {
        return new Response(
          JSON.stringify({ error: 'Channel not found.', code: 'channel_not_found' }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      }
      if (body.text === 'revoked access') {
        return new Response(
          JSON.stringify({ error: 'not found' }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      }
      if (body.text === 'late steer') {
        return {
          action: 'steer_unavailable',
          steerable: false,
          runId: 'r1',
          channel: 'ops',
          userMessage: { id: 'u_late', channel: 'ops', role: 'user', body: 'late steer', action: '', runId: 'r1', createdAt: Date.now() },
          replyMessage: { id: 'a_late', channel: 'ops', role: 'agent', body: 'Already generating its final response.', action: 'steer_unavailable', runId: 'r1', createdAt: Date.now() + 1 },
        };
      }
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    const { sendFeedReply } = await d.ssr('/src/v2/data/agents-feed-reply.ts');
    await assert.rejects(
      () => sendFeedReply({ text: 'Hello', channel: 'deleted_ch' }),
      (err) => err && err.code === 'channel_not_found' && err.status === 404,
      '404 channel_not_found must throw AgentsApiError directly',
    );
    await assert.rejects(
      () => sendFeedReply({ text: 'revoked access' }),
      (err) => err && err.status === 404,
      'real server 404 {"error":"not found"} must throw directly, not fall back to startTaskRun',
    );
    assert.equal(runPosts.length, 0, '404 errors with error/code must NEVER fall back to POST /api/agents/runs');

    const res = await sendFeedReply({ text: 'late steer', channel: 'ops' });
    assert.equal(res.action, 'steer_unavailable');
    assert.equal(res.steerable, false);
    assert.equal(runPosts.length, 0, 'steer_unavailable must NEVER fall back to startTaskRun');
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
