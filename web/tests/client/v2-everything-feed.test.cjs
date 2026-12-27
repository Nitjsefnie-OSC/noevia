'use strict';
// L41 PR D2: Everything conversational feed + bare composer on Agents home.
// Verifies:
// - Centre renders dated conversational check-ins (briefing, Heads up alert, update, inline approval)
//   with clickable inline task links opening #/agents/tasks/<id> (never a black box).
// - Centre does NOT duplicate the Needs you / Running lists; the right collapsible TasksPanel is the single list.
// - Bare composer (+ / Message Noevia / unavailable mic / send) starts a real task with ask approval and
//   no project picker, appends the user message + agent routing reply with clickable run link.
// - Mobile viewport shows the Tasks · N trigger pill matching TasksPanel count 1:1.
// - Chat and Diary stay talk-only (no background task creation).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const srcPath = require('./src-path.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const SETTINGS = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
const SUMMARY = {
  needsYou: 1, unread: 2, running: 1, since: now - 3600_000,
  away: { finished: 1, outputs: 1, needs: 1, lines: [] },
  agent: { name: 'Noevia agent', status: 'running', last: now - 5000 },
};

const RUNS = [
  { id: 'r-need', title: 'Approve backup rotation', channel: 'ops', state: 'needs-input', bucket: 'needs-you', elapsedMs: 300_000, createdAt: now - 300_000, archived: false },
  { id: 'r-run', title: 'Check model throughput', channel: 'ops', state: 'running', bucket: 'active', elapsedMs: 25_000, createdAt: now - 25_000, archived: false },
  { id: 'r-done', title: 'Morning brief', channel: 'brief', state: 'done', bucket: 'finished', elapsedMs: 12_000, createdAt: now - 1_800_000, archived: false },
];

const FEED = [
  {
    id: 'f-brief', kind: 'briefing', runId: 'r-done', channel: 'brief', createdAt: now - 1_800_000,
    title: 'Good morning check-in', points: ['Synthetic check alpha ready', 'Synthetic check beta finished'],
    links: [{ id: 'r-run', title: 'Check model throughput', state: 'running' }], readAt: null, dismissedAt: null,
  },
  {
    id: 'f-alert', kind: 'alert', channel: 'ops', createdAt: now - 600_000,
    title: 'Snapshot window closing', source: 'Backups', body: 'Verify the archive before 22:00.',
    links: [], readAt: null, dismissedAt: null,
  },
  {
    id: 'f-appr', kind: 'approval', runId: 'r-need', channel: 'ops', createdAt: now - 290_000,
    title: 'Approve backup rotation', agent: 'Noevia agent', action: 'rotate-backup', detail: 'Needs confirmation before rotating snapshot',
    approval: { id: 'appr-1', state: 'open' }, links: [], readAt: null, dismissedAt: null,
  },
];

const CODE_TASKS = [
  {
    id: 'ct-wait', projectId: 'proj-qa', projectName: 'QA Project', title: 'QA synthetic code task',
    status: 'waiting_approval', stage: 'edit', updatedAt: now - 60_000, approvalAction: 'write file',
  },
  {
    id: 'ct-run', projectId: 'proj-qa', projectName: 'QA Project', title: 'QA second task',
    status: 'running', stage: 'test', updatedAt: now - 30_000, approvalAction: null,
  },
];

function makeServer({ runs = RUNS, feed = FEED, codeTasks = CODE_TASKS, settings = SETTINGS } = {}) {
  const calls = { runPosts: [], approvals: [], dismissals: [] };
  const handler = async (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel === '/api/specialists') return undefined;
    if (rel === '/api/spaces') return undefined;
    if (rel.startsWith('/api/agents/summary')) return SUMMARY;
    if (rel.startsWith('/api/agents/feed') && method === 'GET') return { items: feed, next: null };
    if (/\/api\/agents\/feed\/[^/]+\/dismiss$/.test(rel) && method === 'POST') {
      calls.dismissals.push(rel);
      return { ok: true };
    }
    if (/^\/api\/agents\/approvals\/[^/]+$/.test(rel) && method === 'POST') {
      calls.approvals.push({ rel, body });
      return { state: body.choice === 'approve' ? 'approved' : 'rejected' };
    }
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York', days: [1, 2, 3, 4, 5] } };
    if (rel === '/api/agents/runs' && method === 'POST') {
      calls.runPosts.push(body);
      return { runId: 'r-routed-1' };
    }
    if (rel.startsWith('/api/agents/runs') && method === 'GET') return { runs };
    if (rel === '/api/agents/settings') return settings;
    if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (rel.startsWith('/api/agents/audit')) return { entries: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: codeTasks, total: codeTasks.length };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    return undefined;
  };
  return { handler, calls };
}

async function mountAgents(d, { hash = '#/agents', isMobile = false, inspectorOpen = !isMobile } = {}) {
  if (!globalThis.DOMRect) {
    globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } };
  }
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) {
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  }
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  d.w.location.hash = hash;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  let open = inspectorOpen;
  const openCalls = [];
  const shell = {
    isMobile, isTablet: false,
    get inspectorOpen() { return open; },
    setInspectorOpen(v) { open = v; openCalls.push(v); },
    openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {},
  };
  const E = d.React.createElement;
  await d.mount(
    E(ShellContext.Provider, { value: shell },
      E(TooltipProvider, null,
        E(UnfinishedProvider, null,
          E(AreasProvider, null,
            E(ActiveTasksProvider, null,
              E(AgentsSurface)))))),
  );
  await d.settle(200);
  return { openCalls };
}

test('pure model orders feed oldest -> newest, excludes dismissed items, appends user + routed reply, and matches TasksPanel summary count', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { buildEverythingTimeline, countTasksPanelSummary } = await d.ssr('/src/v2/surfaces/everything-feed-model.ts');
    const items = [
      { id: 'f2', kind: 'alert', channel: 'ops', when: '09:00', createdAt: now - 600_000, title: 'Later alert', body: 'Check logs' },
      { id: 'f1', kind: 'briefing', channel: 'brief', when: '08:00', createdAt: now - 3_600_000, title: 'Morning brief', points: ['Point 1'] },
      { id: 'f3', kind: 'update', channel: 'ops', when: '09:05', createdAt: now - 500_000, title: 'Dismissed', body: 'Gone', dismissedAt: now - 400_000 },
    ];
    const turns = [{ id: 't1', prompt: 'Check backup status', createdAt: now - 10_000, runId: 'r-new' }];
    const entries = buildEverythingTimeline(items, turns, () => '09:10');
    assert.deepEqual(entries.map((e) => [e.kind, e.id]), [
      ['feed', 'f1'],
      ['feed', 'f2'],
      ['user', 'user-t1'],
      ['agent-route', 'route-t1'],
    ]);
    assert.equal(entries[0].showTimestamp, true);
    assert.equal(entries[1].showTimestamp, true, 'gap > 20 min starts new timestamp group');
    assert.equal(entries[3].showTimestamp, false, 'agent-route attaches directly after user turn');

    const summary = countTasksPanelSummary(
      [
        { id: 'r-need', title: 'Need', channel: 'ops', state: 'needs-input', elapsed: '5m', bucket: 'needs-you', archived: false },
        { id: 'r-run', title: 'Run', channel: 'ops', state: 'running', elapsed: '1m', bucket: 'active', archived: false },
      ],
      [],
      CODE_TASKS,
    );
    assert.deepEqual(summary, { important: 4, needsInput: 2 });
  });
});

test('Everything feed replaces duplicate Needs you/Running lists so right TasksPanel is the single live list', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, { isMobile: false, inspectorOpen: true });
    const feed = await d.waitFor(() => d.q('[data-everything-feed]'), { what: 'Everything feed' });
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'single right Tasks panel' });
    await d.waitFor(() => panel.querySelector('[data-tasks-panel-row="code-ct-wait"]'), { what: 'code tasks loaded in Tasks panel' });

    // Zero duplicate Needs you / Running lists in the centre
    assert.equal(feed.querySelector('[data-agent-section="needs"]'), null, 'no duplicate Needs you section in centre');
    assert.equal(feed.querySelector('[data-agent-section="running"]'), null, 'no duplicate Running section in centre');
    assert.equal(feed.querySelector('[data-agent-section="earlier"]'), null, 'no duplicate Recent section in centre');

    // Conversational check-ins appear in the centre with inline links and Heads up alert
    assert.ok(feed.querySelector('[data-feed-card="briefing"]'), 'briefing check-in card rendered');
    assert.ok(feed.querySelector('[data-feed-card="alert"]'), 'Heads up alert card rendered');
    assert.match(feed.querySelector('[data-feed-card="alert"]').textContent, /Heads up/);
    assert.ok(feed.querySelector('[data-feed-card="approval"]'), 'inline approval card rendered');

    // Right TasksPanel holds all 5 important items (2 runs + 2 code tasks + 1 ready-for-review briefing)
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-need"][data-task-ring="needs-input"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="code-ct-wait"][data-task-ring="needs-input"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-run"][data-task-ring="running"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="code-ct-run"][data-task-ring="running"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-done"][data-task-ring="ready-for-review"]'));

    // Inline approval works directly in the feed
    await d.click(feed.querySelector('[data-feed-card="approval"] [data-agent-action="approve"]'));
    await d.waitFor(() => calls.approvals.length === 1, { what: 'approval POST' });
    assert.equal(calls.approvals[0].body.choice, 'approve');

    // Inline task link opens inspectable RunDetail
    await d.click(feed.querySelector('[data-feed-task-link="r-run"]'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/agents/tasks/r-run', 'inline task link opens RunDetail');
  });
});

test('bare composer (+ | Message Noevia | send; no microphone until speaking works) starts a real task and appends user + routed reply', async () => {
  const { handler, calls } = makeServer({ feed: [], runs: [], codeTasks: [] });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, { isMobile: false, inspectorOpen: true });
    const composer = await d.waitFor(() => d.q('[data-bare-composer]'), { what: 'bare composer' });
    assert.equal(composer.querySelector('[data-bare-mic]'), null, 'no greyed microphone: it comes back when speaking works');
    assert.ok(composer.querySelector('[data-bare-plus]'), '+ options button present');
    const box = composer.querySelector('textarea#agent-home-draft');
    assert.equal(box.getAttribute('placeholder'), 'Message Noevia');

    await d.setValue(box, 'Check synthetic disk health');
    await d.click(composer.querySelector('[data-draft-send]'));
    await d.waitFor(() => d.q('[data-feed-card="user"]'), { what: 'user message bubble' });

    assert.equal(calls.runPosts.length, 1);
    assert.equal(calls.runPosts[0].kind, 'task');
    assert.equal(calls.runPosts[0].prompt, 'Check synthetic disk health');
    assert.equal(calls.runPosts[0].approval, 'ask');
    assert.equal('projectId' in calls.runPosts[0], false);

    assert.match(d.q('[data-feed-card="user"]').textContent, /Check synthetic disk health/);
    const openLink = d.q('[data-feed-card="agent-route"] [data-draft-open-task]');
    assert.ok(openLink, 'agent routing reply embeds inspectable task link');
    await d.click(openLink);
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/agents/tasks/r-routed-1');
  });
});

test('mobile viewport shows compact Tasks pill matching TasksPanel active count and opens the drawer', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    const { openCalls } = await mountAgents(d, { isMobile: true, inspectorOpen: false });
    const pill = await d.waitFor(() => d.q('[data-mobile-tasks-pill]'), { what: 'mobile Tasks pill' });
    await d.waitFor(() => /Tasks · 5/.test(pill.textContent), { what: 'pill count matches runs + code tasks + ready brief (5)' });
    await d.click(pill);
    assert.deepEqual(openCalls, [true], 'clicking pill opens the single Tasks drawer');
  });
});

test('Chat and Diary remain talk-only and never import Agents background task dispatch', () => {
  const v2 = srcPath('v2');
  const chat = fs.readFileSync(path.join(v2, 'surfaces', 'Chat.tsx'), 'utf8');
  const diary = fs.readFileSync(path.join(v2, 'surfaces', 'Diary.tsx'), 'utf8');
  for (const [name, src] of [['Chat.tsx', chat], ['Diary.tsx', diary]]) {
    assert.doesNotMatch(src, /EverythingFeed|TasksPanel|startTaskRun/, `${name} must remain talk-only`);
  }
});

test('noevia#4039: a task reply stays out of the way of its result card and speaks when the card is gone', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { buildEverythingTimeline } = await d.ssr('/src/v2/surfaces/everything-feed-model.ts');
    const done = { id: 'fm_done', channel: '', role: 'agent', body: 'Three things to do.', action: 'task_done', runId: 'r9', createdAt: now };
    const card = { id: 'f9', kind: 'update', runId: 'r9', channel: 'tasks', createdAt: now, title: 'Weekly', body: 'Three things to do.', links: [], readAt: null, dismissedAt: null, when: '' };
    const notice = { ...card, id: 'f8', createdAt: now - 60_000, title: 'Task delayed: no model loaded' };
    const kinds = (feed, messages) => buildEverythingTimeline(feed, [], () => '', messages).map((e) => e.kind);

    assert.deepEqual(kinds([card], [done]), ['feed']);
    // An earlier notice of the same run is not the result, and neither is a dismissed card.
    assert.deepEqual(kinds([notice], [done]), ['feed', 'agent-result']);
    assert.deepEqual(kinds([{ ...card, dismissedAt: now }], [done]), ['agent-result']);
    const failed = buildEverythingTimeline([], [], () => '', [{ ...done, action: 'task_failed' }])[0];
    assert.equal(failed.kind, 'agent-result');
    assert.equal(failed.failed, true);
    assert.equal(failed.runId, 'r9');
  });
});

test('the box over the end of the feed grows (a long draft, a file): whoever is at the end stays there, a question that comes is met, and nobody further up is moved', async () => {
  const feed = FEED.filter((f) => f.kind !== 'approval');
  const { handler } = makeServer({ feed });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    const at = { top: 0, talk: 5000, foot: 120 }, box = d.w.HTMLElement.prototype.getBoundingClientRect, was = [global.ResizeObserver, d.w.ResizeObserver];
    const watched = []; global.ResizeObserver = d.w.ResizeObserver = class { constructor(f) { this.f = f; } observe(el) { watched.push([el, this.f]); } unobserve() {} disconnect() {} };
    const mark = (el) => (el.hasAttribute('data-request-start') ? 5100 : el.hasAttribute('data-request-end') ? 6900 : null);
    d.w.HTMLElement.prototype.getBoundingClientRect = function () { const y = mark(this); return y === null ? box.call(this) : { x: 0, y: y - at.top, top: y - at.top, bottom: y - at.top + 1, left: 0, right: 0, width: 0, height: 1 }; };
    try {
      await mountAgents(d);
      const talk = (await d.waitFor(() => d.q('[data-everything-feed]'), { what: 'the feed' })).querySelector('.overflow-y-auto');
      // The feed is 800 high and runs on beneath the box; what that covers is room inside the feed. A question gives the box a place of its own again.
      const room = () => (d.q('[data-asks]') ? 0 : at.foot), high = () => 800 - at.foot + room();
      Object.defineProperties(talk, { scrollHeight: { get: () => at.talk + room() }, clientHeight: { get: high }, scrollTop: { get: () => at.top, set: (y) => { at.top = Math.max(0, Math.min(y, at.talk + room() - high())); } } });
      const grows = (px) => d.act(async () => { at.foot = px; talk.style.paddingBottom = `${px}px`; for (const [el, f] of watched) if (el.classList.contains('run-foot')) f([]); });
      const scrolls = (y) => d.act(async () => { talk.scrollTop = y; talk.dispatchEvent(new d.w.Event('scroll')); });
      const end = () => at.talk - 800 + at.foot;
      await scrolls(1e6); await grows(120); assert.equal(at.top, 4320, 'the last line stands over the box'); await grows(260); assert.equal(at.top, 4460, 'and over a higher one');
      await scrolls(1000); await grows(200); assert.equal(at.top, 1000, 'further up nothing moves');
      await scrolls(1e6); await grows(320); assert.equal(at.top, end());
      talk.style.paddingBottom = '0px'; at.talk = 7000;
      feed.push({ ...FEED[2], arguments: { content: 'a line\n'.repeat(90) } }); await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.waitFor(() => d.q('[data-asks]'), { what: 'the question' });
      assert.equal(at.top, 5088, 'the question is met at its beginning');
      await grows(400); assert.equal(at.top, 5088, 'and the box moves nobody away from it');
    } finally { d.w.HTMLElement.prototype.getBoundingClientRect = box; [global.ResizeObserver, d.w.ResizeObserver] = was; }
  });
});

test('a long question comes while he reads further up, and he goes to its end by himself: the next news leaves him at the end of the page, not back at its beginning', async () => {
  const feed = FEED.filter((f) => f.kind !== 'approval');
  const { handler } = makeServer({ feed });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    // jsdom lays nothing out: a page of 5000 in a window of 600, and the question from 3000 to 4900.
    const at = { top: 0, all: 5000 }, box = d.w.HTMLElement.prototype.getBoundingClientRect;
    const mark = (el) => (el.hasAttribute('data-request-start') ? 3000 : el.hasAttribute('data-request-end') ? 4900 : null);
    d.w.HTMLElement.prototype.getBoundingClientRect = function () { const y = mark(this); return y === null ? box.call(this) : { x: 0, y: y - at.top, top: y - at.top, bottom: y - at.top + 1, left: 0, right: 0, width: 0, height: 1 }; };
    await mountAgents(d);
    const talk = (await d.waitFor(() => d.q('[data-everything-feed]'), { what: 'the feed' })).querySelector('.overflow-y-auto');
    Object.defineProperties(talk, { scrollHeight: { get: () => at.all }, clientHeight: { get: () => 600 }, scrollTop: { get: () => at.top, set: (y) => { at.top = Math.max(0, Math.min(y, at.all - 600)); } } });
    const comes = async (item, there) => { feed.push(item); await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.waitFor(there, { what: item.title }); };
    const goes = (y) => d.act(async () => { talk.scrollTop = y; talk.dispatchEvent(new d.w.Event('scroll')); });
    await comes({ ...FEED[1], id: 'f-first', title: 'First news', createdAt: now - 500_000 }, () => d.text().includes('First news'));
    await goes(1000);
    await comes({ ...FEED[2], arguments: { content: 'a line\n'.repeat(90) } }, () => d.q('[data-asks]'));
    assert.equal(at.top, 1000, 'it comes, and he stays where he reads');
    await goes(4400);
    at.all = 5100;
    await comes({ ...FEED[1], id: 'f-next', title: 'Next news', createdAt: now - 1000 }, () => d.text().includes('Next news'));
    assert.equal(at.top, 4500, 'at the end of the page');
    d.w.HTMLElement.prototype.getBoundingClientRect = box;
  });
});
