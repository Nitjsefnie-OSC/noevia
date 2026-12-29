'use strict';
// L41 PR D1: Collapsible right Tasks panel on Agents home (All | Suggested | Scheduled,
// one-line quick-add, status rings, Ready-for-review inline excerpts, Resolved/Archived
// accordions, live /api/agents/schedules tab, click-through to inspectable RunDetail,
// and 1:1 consistency with AgentHome Needs you + Running across runs, approvals, and code tasks).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const SETTINGS = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
const SUMMARY = {
  needsYou: 1, unread: 1, running: 1, since: now - 3600_000,
  away: { finished: 1, outputs: 1, needs: 1, lines: [] },
  agent: { name: 'Noevia agent', status: 'running', last: now - 5000 },
};

const SAMPLE_RUNS = [
  { id: 'r-need', title: 'Approve backup rotation', channel: 'server-ops', state: 'needs-input', bucket: 'needs-you', elapsedMs: 600_000, createdAt: now - 600_000, archived: false },
  { id: 'r-run', title: 'Check model throughput', channel: 'server-ops', state: 'running', bucket: 'active', elapsedMs: 45_000, createdAt: now - 45_000, archived: false },
  { id: 'r-ready', title: 'Morning brief summary', channel: 'brief', state: 'done', bucket: 'finished', elapsedMs: 12_000, createdAt: now - 120_000, archived: false },
  { id: 'r-resolved', title: 'Old tidy task', channel: 'general', state: 'done', bucket: 'finished', elapsedMs: 8_000, createdAt: now - 900_000, archived: false },
  { id: 'r-arch', title: 'Archived check', channel: 'general', state: 'done', bucket: 'finished', elapsedMs: 5_000, createdAt: now - 3_600_000, archived: true },
];

const SAMPLE_FEED = [
  {
    id: 'f-appr', kind: 'approval', runId: 'r-need', channel: 'server-ops', createdAt: now - 590_000,
    title: 'Approve backup rotation', agent: 'Noevia agent', action: 'rotate-backup', detail: 'Needs confirmation before rotating snapshot',
    approval: { id: 'appr-1', state: 'open' }, links: [], readAt: null, dismissedAt: null,
  },
  {
    id: 'f-ready', kind: 'briefing', runId: 'r-ready', channel: 'brief', createdAt: now - 110_000,
    title: 'Morning brief summary', points: ['Synthetic check alpha passed', 'Synthetic check beta queued'],
    links: [{ id: 'r-ready', title: 'Morning brief summary', state: 'done' }], readAt: null, dismissedAt: null,
  },
];

const SAMPLE_CODE_TASKS = [
  {
    id: 'ct-wait', projectId: 'proj-qa', projectName: 'QA Synthetic Project', title: 'QA synthetic code task',
    status: 'waiting_approval', stage: 'edit', updatedAt: now - 60_000, approvalAction: 'write file',
  },
  {
    id: 'ct-run', projectId: 'proj-qa', projectName: 'QA Synthetic Project', title: 'QA second task',
    status: 'running', stage: 'test', updatedAt: now - 30_000, approvalAction: null,
  },
];

const SAMPLE_SCHEDULES = [
  {
    id: 'brief', kind: 'brief', title: 'Daily brief', prompt: '', rule: '0 8 * * 1-5', timezone: 'America/New_York',
    enabled: true, description: 'Weekdays at 08:00', nextRunAt: now + 3_600_000, nextRun: 'Tomorrow 08:00',
    lastRunAt: null, lastResult: null, origin: 'migrated_briefing', note: null,
  },
  {
    id: 'sched-custom', kind: 'task', title: 'Check synthetic backups', prompt: 'Check synthetic backups', rule: '0 9 * * 1',
    timezone: 'America/New_York', enabled: true, description: 'Mondays at 09:00', nextRunAt: now + 86_400_000, nextRun: 'Monday 09:00',
    lastRunAt: null, lastResult: null, origin: 'phrase', note: null,
  },
];

function makeServer({
  runs = SAMPLE_RUNS,
  feed = SAMPLE_FEED,
  codeTasks = [],
  schedules = SAMPLE_SCHEDULES,
  flags = { agents: true, codeHarness: true },
} = {}) {
  const calls = { runPosts: [], scheduleParses: [], scheduleCreates: [], scheduleToggles: [], scheduleDeletes: [], scheduleGets: 0 };
  let scheduleList = schedules.map((s) => ({ ...s }));
  const handler = async (rel, method, body) => {
    if (rel === '/api/features') return { flags, features: [] };
    if (rel === '/api/specialists') return undefined;
    if (rel === '/api/spaces') return undefined;
    if (rel.startsWith('/api/agents/summary')) return SUMMARY;
    if (rel.startsWith('/api/agents/feed')) return { items: feed, next: null };
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York', days: [1, 2, 3, 4, 5] } };
    if (rel === '/api/agents/runs' && method === 'POST') {
      calls.runPosts.push(body);
      return { runId: 'r-quick-1' };
    }
    if (rel.startsWith('/api/agents/runs') && method === 'GET') return { runs };
    if (rel === '/api/agents/settings') return SETTINGS;
    if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (rel.startsWith('/api/agents/audit')) return { entries: [] };
    if (rel === '/api/agents/schedules' && method === 'GET') {
      calls.scheduleGets += 1;
      return { schedules: scheduleList };
    }
    if (rel === '/api/agents/schedules/parse' && method === 'POST') {
      calls.scheduleParses.push(body);
      return {
        ok: true,
        parsed: {
          kind: 'task', rule: '0 7 * * 1-5', timezone: body.timezone || 'America/New_York',
          description: 'Weekdays at 07:00', task: 'Check logs', nextRunAt: now + 7_200_000, nextRun: 'Tomorrow 07:00',
          confirm: 'Weekdays at 07:00: "Check logs". First run Tomorrow 07:00.', method: 'rules',
        },
      };
    }
    if (rel === '/api/agents/schedules' && method === 'POST') {
      calls.scheduleCreates.push(body);
      const created = {
        id: 'sched-new', kind: body.kind || 'task', title: body.prompt || 'New schedule', prompt: body.prompt || '',
        rule: body.rule, timezone: body.timezone, enabled: true, description: 'Weekdays at 07:00',
        nextRunAt: now + 7_200_000, nextRun: 'Tomorrow 07:00', lastRunAt: null, lastResult: null, origin: 'api', note: null,
      };
      scheduleList = [...scheduleList, created];
      return { created: true, schedule: created };
    }
    const toggleMatch = /^\/api\/agents\/schedules\/([^/]+)\/(pause|resume)$/.exec(rel);
    if (toggleMatch && method === 'POST') {
      const [, id, action] = toggleMatch;
      calls.scheduleToggles.push({ id, action });
      scheduleList = scheduleList.map((s) => (s.id === id ? { ...s, enabled: action === 'resume' } : s));
      const updated = scheduleList.find((s) => s.id === id);
      return { schedule: updated };
    }
    const delMatch = /^\/api\/agents\/schedules\/([^/]+)$/.exec(rel);
    if (delMatch && method === 'DELETE') {
      const id = delMatch[1];
      calls.scheduleDeletes.push(id);
      scheduleList = scheduleList.filter((s) => s.id !== id);
      return { deleted: true };
    }
    if (rel.startsWith('/api/code/active')) return { tasks: codeTasks, total: codeTasks.length };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    return undefined;
  };
  return { handler, calls };
}

async function mountAgentsWithInspector(d, { hash = '#/agents', inspectorOpen = true } = {}) {
  if (!globalThis.DOMRect) {
    globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } };
  }
  if (!globalThis.window.DOMRect) {
    globalThis.window.DOMRect = globalThis.DOMRect;
  }
  if (!globalThis.ResizeObserver) {
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  }
  if (!globalThis.window.ResizeObserver) {
    globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  }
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
  const shell = {
    isMobile: false, isTablet: false,
    get inspectorOpen() { return open; },
    setInspectorOpen(v) { open = v; },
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
}

test('pure model classifies runs, approvals, and active code tasks with ring ordering and filters', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { buildTasksPanelGroups } = await d.ssr('/src/v2/surfaces/tasks-panel-model.ts');
    const runs = [
      { id: 'r-ready', title: 'Brief', channel: 'brief', state: 'done', elapsed: '2m', bucket: 'finished', archived: false },
      { id: 'r-run', title: 'Build check', channel: 'ops', state: 'running', elapsed: '1m', bucket: 'active', archived: false },
      { id: 'r-need', title: 'Need ok', channel: 'ops', state: 'needs-input', elapsed: '5m', bucket: 'needs-you', archived: false },
      { id: 'r-plain', title: 'Done plain', channel: 'general', state: 'done', elapsed: '9m', bucket: 'finished', archived: false },
      { id: 'r-arch', title: 'Old archived', channel: 'general', state: 'done', elapsed: '2d', bucket: 'finished', archived: true },
    ];
    const feed = [
      { id: 'f1', kind: 'briefing', runId: 'r-ready', channel: 'brief', when: '08:00', title: 'Brief', points: ['Alpha line', 'Beta line'] },
    ];
    const g = buildTasksPanelGroups(runs, feed, { codeTasks: SAMPLE_CODE_TASKS });
    assert.deepEqual(g.important.map((i) => [i.id, i.ring]), [
      ['r-need', 'needs-input'],
      ['code-ct-wait', 'needs-input'],
      ['r-run', 'running'],
      ['code-ct-run', 'running'],
      ['r-ready', 'ready-for-review'],
    ]);
    assert.deepEqual(g.important[4].excerpt.lines, ['Alpha line', 'Beta line']);
    assert.deepEqual(g.resolved.map((i) => i.id), ['r-plain']);
    assert.deepEqual(g.archived.map((i) => i.id), ['r-arch']);

    const onlyReady = buildTasksPanelGroups(runs, feed, { filter: 'ready-for-review', codeTasks: SAMPLE_CODE_TASKS });
    assert.deepEqual(onlyReady.important.map((i) => i.id), ['r-ready']);
    assert.equal(onlyReady.resolved.length, 0);

    const searched = buildTasksPanelGroups(runs, feed, { query: 'synthetic code', codeTasks: SAMPLE_CODE_TASKS });
    assert.deepEqual(searched.important.map((i) => i.id), ['code-ct-wait']);
  });
});

test('schedule parsers handle valid responses and drop malformed entries', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const { parseSchedulesResponse, parseScheduleProposal } = await d.ssr('/src/v2/data/agents-schedules-api.ts');
    const parsed = parseSchedulesResponse({ schedules: [SAMPLE_SCHEDULES[0], { bad: true }, null] });
    assert.equal(parsed.length, 1);
    assert.equal(parsed[0].id, 'brief');
    assert.equal(parsed[0].enabled, true);

    const prop = parseScheduleProposal({ ok: true, parsed: { kind: 'task', rule: '0 7 * * 1-5', timezone: 'America/New_York', description: 'Weekdays at 07:00', task: 'Check logs', confirm: 'Weekdays at 07:00: "Check logs".' } });
    assert.ok(prop);
    assert.equal(prop.rule, '0 7 * * 1-5');
    assert.equal(parseScheduleProposal({ ok: true, parsed: {} }), null);
  });
});

test('consistency: TasksPanel is the single live list (runs, approvals, and code tasks) and centre has no duplicate Needs you / Running lists', async () => {
  const { handler } = makeServer({ codeTasks: SAMPLE_CODE_TASKS });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    await d.waitFor(() => panel.querySelector('[data-tasks-panel-row="code-ct-wait"]'), { what: 'waiting code task in panel' });

    // Centre renders EverythingFeed with zero duplicate Needs you / Running sections.
    assert.ok(d.q('[data-everything-feed]'), 'centre renders EverythingFeed');
    assert.equal(d.qa('[data-agent-section="needs"]').length, 0, 'no duplicate Needs you section in centre');
    assert.equal(d.qa('[data-agent-section="running"]').length, 0, 'no duplicate Running section in centre');

    const panelImportant = panel.querySelector('[data-tasks-group="important"]');
    const panelText = panelImportant.textContent;
    for (const title of ['Approve backup rotation', 'QA synthetic code task', 'Check model throughput', 'QA second task', 'Morning brief summary']) {
      assert.ok(panelText.includes(title), `Tasks panel Important group must include "${title}"`);
    }

    assert.ok(panel.querySelector('[data-tasks-panel-row="r-need"][data-task-ring="needs-input"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="code-ct-wait"][data-task-ring="needs-input"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-run"][data-task-ring="running"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="code-ct-run"][data-task-ring="running"]'));
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-ready"][data-task-ring="ready-for-review"]'));

    // Clicking a code task row in the panel navigates to its project page
    await d.click(panel.querySelector('[data-tasks-row-open="ct-wait"]'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/projects/proj-qa', 'clicking code task opens its project');
  });
});

test('Agents home renders collapsible right Tasks panel with status rings, excerpt, accordions, and click-through inspectability', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    assert.ok(panel, 'Tasks panel mounts inside SurfaceLayout inspector');
    assert.equal(d.qa('[role="tablist"]').length, 0, 'uses radiogroup, not tablist');
    assert.equal(d.qa('textarea').length, 1, 'only AgentDraft uses a textarea');

    assert.ok(panel.querySelector('[data-tasks-panel-row="r-need"][data-task-ring="needs-input"]'), 'needs-input ring');
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-run"][data-task-ring="running"]'), 'running ring');
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-ready"][data-task-ring="ready-for-review"]'), 'ready-for-review ring');

    const excerpt = panel.querySelector('[data-tasks-excerpt="r-ready"]');
    assert.ok(excerpt, 'inline excerpt shown for Ready for review');
    assert.match(excerpt.textContent, /Synthetic check alpha passed/);

    assert.equal(panel.querySelector('[data-tasks-panel-row="r-resolved"]'), null, 'Resolved collapsed by default');
    await d.click(panel.querySelector('[data-tasks-accordion="resolved"]'));
    await d.settle(50);
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-resolved"]'), 'Resolved expands on click');

    assert.equal(panel.querySelector('[data-tasks-panel-row="r-arch"]'), null, 'Archived collapsed by default');
    await d.click(panel.querySelector('[data-tasks-accordion="archived"]'));
    await d.settle(50);
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-arch"]'), 'Archived expands on click');

    assert.equal(calls.scheduleGets, 0, 'schedules load lazily');

    await d.click(panel.querySelector('[data-tasks-row-open="r-run"]'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/agents/tasks/r-run', 'clicking row opens inspectable run detail');
  });
});

test('one-line quick-add starts a real task with ask approval and no project', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    const input = panel.querySelector('[data-tasks-add-input]');
    await d.setValue(input, 'Summarise synthetic logs');
    await d.click(panel.querySelector('[data-tasks-add-submit]'));
    await d.waitFor(() => panel.querySelector('[data-tasks-add-started]'), { what: 'started status' });

    assert.equal(calls.runPosts.length, 1);
    const body = calls.runPosts[0];
    assert.equal(body.kind, 'task');
    assert.equal(body.prompt, 'Summarise synthetic logs');
    assert.equal(body.approval, 'ask');
    assert.equal('projectId' in body, false);
    assert.equal('project' in body, false);
  });
});

test('Suggested tab shows honest empty state and Scheduled tab manages live schedules in plain language', async () => {
  const { handler, calls } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });

    await d.click(panel.querySelector('[data-tasks-tab="suggested"]'));
    await d.settle(50);
    const sug = panel.querySelector('[data-tasks-view="suggested"]');
    assert.ok(sug, 'Suggested view renders');
    assert.match(sug.textContent, /No suggestions yet/);

    await d.click(panel.querySelector('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => panel.querySelector('[data-schedule-row="brief"]'), { what: 'brief schedule row' });
    assert.equal(calls.scheduleGets, 1);
    assert.ok(panel.querySelector('[data-schedule-row="sched-custom"]'), 'custom schedule row renders');

    await d.click(panel.querySelector('[data-schedule-toggle="sched-custom"]'));
    await d.settle(80);
    assert.deepEqual(calls.scheduleToggles, [{ id: 'sched-custom', action: 'pause' }]);

    await d.setValue(panel.querySelector('[data-tasks-schedule-input]'), 'weekdays at 7am, check logs');
    await d.click(panel.querySelector('[data-tasks-schedule-submit]'));
    await d.waitFor(() => panel.querySelector('[data-schedule-proposal]'), { what: 'schedule proposal' });
    assert.equal(calls.scheduleParses.length, 1);
    await d.click(panel.querySelector('[data-schedule-confirm]'));
    await d.waitFor(() => panel.querySelector('[data-schedule-row="sched-new"]'), { what: 'newly saved schedule row' });
    assert.equal(calls.scheduleCreates.length, 1);
    assert.equal(calls.scheduleCreates[0].rule, '0 7 * * 1-5');

    await d.click(panel.querySelector('[data-schedule-delete="sched-custom"]'));
    await d.settle(80);
    assert.deepEqual(calls.scheduleDeletes, ['sched-custom']);
    assert.equal(panel.querySelector('[data-schedule-row="sched-custom"]'), null);
  });
});

test('filter and search narrow visible rows cleanly', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });

    await d.click(panel.querySelector('[data-tasks-filter-toggle]'));
    await d.settle(30);
    await d.click(panel.querySelector('[data-tasks-filter="running"]'));
    await d.settle(30);
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-run"]'));
    assert.equal(panel.querySelector('[data-tasks-panel-row="r-need"]'), null);
    assert.equal(panel.querySelector('[data-tasks-panel-row="r-ready"]'), null);

    await d.click(panel.querySelector('[data-tasks-filter="all"]'));
    await d.click(panel.querySelector('[data-tasks-search-toggle]'));
    await d.settle(30);
    await d.setValue(panel.querySelector('[data-tasks-search]'), 'backup');
    await d.settle(30);
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-need"]'));
    assert.equal(panel.querySelector('[data-tasks-panel-row="r-run"]'), null);
  });
});

test('backend-off Agents surface does not mount Tasks panel or probe schedules', async () => {
  const { handler, calls } = makeServer({ flags: { agents: false } });
  const offHandler = async (rel, method, body) => {
    if (rel.startsWith('/api/agents/')) return { __status: 404, error: 'not found' };
    return handler(rel, method, body);
  };
  await withDom(server, { role: 'admin', hash: '#/agents', handler: offHandler }, async (d) => {
    await mountAgentsWithInspector(d);
    assert.equal(d.q('[data-tasks-panel]'), null, 'no Tasks panel when agents backend is off');
    assert.equal(calls.scheduleGets, 0, 'no schedules request when backend is off');
  });
});

test('Scheduled tab displays lastResult including busy retry and missed states (#3970)', async () => {
  const schedules = [
    { ...SAMPLE_SCHEDULES[0], lastRunAt: now - 60_000, lastResult: 'started' },
    { ...SAMPLE_SCHEDULES[1], lastRunAt: now - 30_000, lastResult: 'busy' },
    {
      ...SAMPLE_SCHEDULES[1],
      id: 'sched-missed',
      title: 'Missed sweep',
      lastRunAt: now - 20_000,
      lastResult: 'missed',
    },
  ];
  const { handler } = makeServer({ schedules });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    await d.click(panel.querySelector('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => panel.querySelector('[data-schedule-row="brief"]'), { what: 'brief schedule row' });

    const briefRes = panel.querySelector('[data-schedule-row="brief"] [data-schedule-last-result="started"]');
    assert.ok(briefRes, 'started lastResult should render on brief row');
    assert.match(briefRes.textContent, /Last: Started/);

    const busyRes = panel.querySelector('[data-schedule-row="sched-custom"] [data-schedule-last-result="busy"]');
    assert.ok(busyRes, 'busy lastResult should render on custom schedule row');
    assert.match(busyRes.textContent, /Busy \(will retry\)/);

    const missedRes = panel.querySelector('[data-schedule-row="sched-missed"] [data-schedule-last-result="missed"]');
    assert.ok(missedRes, 'missed lastResult should render on dropped schedule row');
    assert.match(missedRes.textContent, /Last: Missed/);
  });
});

test('the search finds a schedule with a letter whose accent is beside it (#4704)', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  const named = (id, over) => ({ ...SAMPLE_SCHEDULES[1], id, ...over });
  const { handler } = makeServer({ schedules: [named('s-title', { title: one }), named('s-prompt', { prompt: two }), named('s-other', {})] });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgentsWithInspector(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    await d.click(panel.querySelector('[data-tasks-tab="scheduled"]'));
    const listed = () => [...panel.querySelectorAll('[data-schedule-row]')].map((x) => x.getAttribute('data-schedule-row')).sort();
    await d.waitFor(() => listed().length === 3, { what: 'the schedules' });
    await d.click(panel.querySelector('[data-tasks-search-toggle]'));
    await d.settle(30);
    for (const typed of [two, one]) {
      await d.setValue(panel.querySelector('[data-tasks-search]'), typed);
      await d.settle(30);
      assert.deepEqual(listed(), ['s-prompt', 's-title']);
    }
  });
});
