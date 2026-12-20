'use strict';
// UX #4128: visible Workflows entry in Agents rail/tasks (when nativeWorkflows is enabled for admins),
// TasksPanel Scheduled tab listing workflow timetables alongside agent schedules + ready-made templates,
// and adding a template prompts for when it should run (daily/weekly/hourly/custom/manual).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const FLOW_ID_1 = '1'.repeat(32);
const FLOW_ID_2 = '2'.repeat(32);
const FLOW_ID_NEW = '3'.repeat(32);

const choose = (d, el, value) => d.act(async () => {
  Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value);
  el.dispatchEvent(new d.w.Event('change', { bubbles: true }));
});

const rowText = (d) => [...d.qa('nav[data-rail-mode] .side-top button, nav[data-rail-mode] [data-rail-list] > div > .nav-i, nav[data-rail-mode] [data-rail-list] > .nav-i')]
  .map((b) => b.textContent.trim())
  .filter((t) => t && !/^Search chats/.test(t));

async function mountRail(d, props = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const h = d.React.createElement;
  await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(TooltipProvider, null,
    h(Rail, {
      surface: 'agents',
      mode: 'agents',
      collapsed: false,
      rail: DEFAULT_LAYOUT.rail,
      agentNav: { health: { noevia: true, hermes: false, n8n: false } },
      onToggle() {},
      onSettings() {},
      ...props,
    }))))));
  await d.settle();
}

async function mountTasksPanel(d, props = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { TasksPanel } = await d.ssr('/src/v2/surfaces/TasksPanel.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const h = d.React.createElement;
  await d.mount(h(ActiveTasksProvider, null, h(TasksPanel, {
    runs: [],
    feedItems: [],
    onOpenRun() {},
    async onCancelRun() {},
    async onArchiveRun() {},
    async onRefresh() {},
    ...props,
  })));
  await d.settle();
}

test('rail shows Workflows when nativeWorkflows is enabled and stays clean when flag is off', async () => {
  const railHandler = (flags) => (rel) => {
    if (rel === '/api/features') return { flags, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
    return undefined;
  };

  await withDom(server, { hash: '#/agents', handler: railHandler({ agents: true, nativeWorkflows: true }) }, async (d) => {
    await mountRail(d);
    await d.waitFor(() => rowText(d).includes('Workflows'), { what: 'Workflows row in rail' });
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Workflows', 'Make']);
    await d.click(d.byText('nav[data-rail-mode] button', 'Workflows'));
    assert.equal(d.w.location.hash, '#/agents/workflows');
  });

  await withDom(server, { hash: '#/agents', handler: railHandler({ agents: true }) }, async (d) => {
    await mountRail(d);
    await d.waitFor(() => d.q('[data-rail-list="agents"]'), { what: 'agents rail' });
    await d.settle(120);
    assert.deepEqual(rowText(d), ['Everything', 'Tasks', 'Make']);
  });
});

test('Scheduled tab flag-off makes no /api/flows requests and renders no workflow or template sections', async () => {
  let flowGets = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel === '/api/agents/schedules') return { schedules: [] };
    if (rel.startsWith('/api/flows')) { flowGets++; return { flows: [] }; }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await mountTasksPanel(d);
    await d.click(d.q('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => d.q('[data-schedules-empty]'), { what: 'empty schedules' });
    assert.equal(flowGets, 0, 'must not call /api/flows when flag is off');
    assert.equal(d.q('[data-scheduled-workflows]'), null);
    assert.equal(d.q('[data-scheduled-templates]'), null);
  });
});

test('Scheduled tab flag-on empty state surfaces ready-made templates and add asks when to run', async () => {
  let flows = [];
  const sentCreates = [];
  const handler = (rel, method, body) => {
    const route = rel.split('?')[0];
    if (route === '/api/features') return { flags: { agents: true, nativeWorkflows: true }, features: [] };
    if (route.startsWith('/api/code/active')) return { tasks: [] };
    if (route === '/api/agents/schedules' && method === 'GET') return { schedules: [] };
    if (route === '/api/flows' && method === 'GET') return { flows };
    if (route === '/api/flows/review' && method === 'POST') {
      return {
        definition: body.definition,
        schedule: body.schedule ? { ...body.schedule, nextRunAt: now + 3600_000 } : null,
        outbound: [],
        digest: 'reviewed',
      };
    }
    if (route === '/api/flows' && method === 'POST') {
      sentCreates.push(body);
      const next = {
        id: FLOW_ID_NEW,
        name: body.definition.name,
        description: body.definition.description ?? '',
        enabled: true,
        inputs: body.definition.inputs ?? [],
        steps: body.definition.steps ?? [],
        lastRun: null,
        schedule: body.schedule ? { cron: body.schedule.cron, timezone: body.schedule.timezone, nextRunAt: now + 7200_000 } : null,
        hasHook: false,
      };
      flows = [...flows, next];
      return json({ id: FLOW_ID_NEW }, 201);
    }
    return undefined;
  };

  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountTasksPanel(d);
    await d.click(d.q('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => d.q('[data-scheduled-template="morning"]'), { what: 'templates in empty Scheduled tab' });
    assert.ok(d.q('[data-scheduled-workflows]'), 'workflows section visible');
    assert.match(d.q('[data-schedules-empty]').textContent, /template/i);
    assert.equal(d.qa('[data-scheduled-template]').length, 4, 'all 4 templates shown');

    // Open schedule prompt for Good-morning note
    await d.click(d.q('[data-scheduled-template-add="morning"]'));
    await d.waitFor(() => d.q('[data-flow-starter-schedule="morning"]'), { what: 'schedule prompt dialog' });
    assert.equal(d.q('[data-flows-preset]').value, 'daily', 'defaults to daily');
    assert.match(d.q('[data-flows-schedule-summary]').textContent, /Every day at 08:00/);

    // Validate empty custom cron stays open with inline error
    await choose(d, d.q('[data-flows-preset]'), 'custom');
    await d.setValue(d.q('[data-flows-cron]'), '   ');
    await d.click(d.q('[data-flows-starter-confirm]'));
    await d.waitFor(() => d.q('[data-flows-starter-error]'), { what: 'custom cron validation error' });

    // Pick daily at 07:30 and confirm
    await choose(d, d.q('[data-flows-preset]'), 'daily');
    await d.setValue(d.q('[data-flows-time]'), '07:30');
    await d.waitFor(() => /Every day at 07:30/.test(d.q('[data-flows-schedule-summary]').textContent), { what: 'updated summary' });
    await d.click(d.q('[data-flows-starter-confirm]'));

    await d.waitFor(() => d.q(`[data-scheduled-flow-row="${FLOW_ID_NEW}"]`), { what: 'new daily workflow listed in Scheduled tab' });
    assert.equal(sentCreates.length, 1);
    assert.equal(sentCreates[0].schedule.cron, '30 7 * * *');
    assert.match(d.q(`[data-scheduled-flow-row="${FLOW_ID_NEW}"]`).textContent, /Good-morning note/);
    assert.match(d.q(`[data-scheduled-flow-row="${FLOW_ID_NEW}"]`).textContent, /Every day at 07:30/);
    assert.ok(d.q('[data-scheduled-template-have="morning"]'), 'template marked Added');
    assert.match(d.q('[data-scheduled-flow-notice]').textContent, /Added Good-morning note\. Every day at 07:30\./);

    // Open Workflows button navigates straight to #/agents/workflows
    await d.click(d.q('[data-scheduled-open-workflows]'));
    assert.equal(d.w.location.hash, '#/agents/workflows');
  });
});

test('Scheduled tab lists workflow timetables alongside agent schedules, toggles, edits, and filters', async () => {
  let flows = [
    {
      id: FLOW_ID_1, name: 'Daily digest', description: 'Summarises news', enabled: true, inputs: [], steps: [], lastRun: null,
      schedule: { cron: '0 9 * * *', timezone: 'America/New_York', nextRunAt: now + 3600_000 }, hasHook: false,
    },
    {
      id: FLOW_ID_2, name: 'Manual flow', description: 'Only on demand', enabled: true, inputs: [], steps: [], lastRun: null,
      schedule: null, hasHook: false,
    },
  ];
  const toggles = [];
  const handler = (rel, method, body) => {
    const route = rel.split('?')[0];
    if (route === '/api/features') return { flags: { agents: true, nativeWorkflows: true }, features: [] };
    if (route.startsWith('/api/code/active')) return { tasks: [] };
    if (route === '/api/agents/schedules') {
      return {
        schedules: [{
          id: 'brief', kind: 'brief', title: 'Morning brief', prompt: '', rule: '0 8 * * 1-5', timezone: 'America/New_York',
          enabled: true, description: 'Weekdays at 08:00', nextRunAt: now + 1800_000, nextRun: 'Tomorrow 08:00',
          lastRunAt: null, lastResult: null, origin: 'migrated_briefing', note: null,
        }],
      };
    }
    if (route === '/api/flows' && method === 'GET') return { flows };
    if (route === `/api/flows/${FLOW_ID_1}/enabled` && method === 'POST') {
      toggles.push(body);
      flows = flows.map((f) => (f.id === FLOW_ID_1 ? { ...f, enabled: body.enabled } : f));
      return { id: FLOW_ID_1, enabled: body.enabled };
    }
    if (route === `/api/flows/${FLOW_ID_1}/schedule` && method === 'PUT') {
      flows = flows.map((f) => (f.id === FLOW_ID_1 ? { ...f, schedule: { cron: body.cron, timezone: body.timezone, nextRunAt: now + 7200_000 } } : f));
      return { id: FLOW_ID_1, schedule: flows[0].schedule };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    await mountTasksPanel(d);
    await d.click(d.q('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => d.q(`[data-scheduled-flow-row="${FLOW_ID_1}"]`) && d.q('[data-schedule-row="brief"]'), { what: 'both lists rendered' });
    assert.equal(d.q(`[data-scheduled-flow-row="${FLOW_ID_2}"]`), null, 'unscheduled workflow excluded from Scheduled tab');

    // Toggle pause
    await d.click(d.q(`[data-scheduled-flow-toggle="${FLOW_ID_1}"]`));
    await d.waitFor(() => toggles.length === 1 && /Paused/.test(d.q(`[data-scheduled-flow-row="${FLOW_ID_1}"]`).textContent), { what: 'paused workflow' });
    assert.equal(toggles[0].enabled, false);

    // Search filters both lists
    await d.click(d.q('[data-tasks-search-toggle]'));
    await d.setValue(d.q('[data-tasks-search]'), 'digest');
    await d.waitFor(() => d.q('[data-schedule-row="brief"]') === null && d.q(`[data-scheduled-flow-row="${FLOW_ID_1}"]`) !== null, { what: 'filtered to digest' });
  });
});

test('Scheduled tab hides workflow sections cleanly when /api/flows returns 403', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: true, nativeWorkflows: true }, features: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel === '/api/agents/schedules') {
      return {
        schedules: [{
          id: 'brief', kind: 'brief', title: 'Morning brief', prompt: '', rule: '0 8 * * 1-5', timezone: 'America/New_York',
          enabled: true, description: 'Weekdays at 08:00', nextRunAt: now + 1800_000, nextRun: 'Tomorrow 08:00',
          lastRunAt: null, lastResult: null, origin: 'migrated_briefing', note: null,
        }],
      };
    }
    if (rel === '/api/flows') return json({ error: 'Forbidden' }, 403);
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    await mountTasksPanel(d);
    await d.click(d.q('[data-tasks-tab="scheduled"]'));
    await d.waitFor(() => d.q('[data-schedule-row="brief"]'), { what: 'agent schedule still loads' });
    await d.settle(100);
    assert.equal(d.q('[data-scheduled-workflows]'), null);
    assert.equal(d.q('[data-scheduled-templates]'), null);
  });
});
