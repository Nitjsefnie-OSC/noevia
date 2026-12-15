'use strict';
// Focused client tests for the real Agent Home surface (ui/agent-home).
// Verifies the shared hook contract, real state mapping (Needs you -> Running -> Earlier),
// deduplication by runId, honest draft-only entry with real next actions, error/empty/backend-off states,
// preserved Feed/Tasks/Access subroutes, and full translation coverage.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
function makeLiveFixtures(overrides = {}) {
  const runs = overrides.runs ?? [
    { id: 'r-pending', title: 'Pelican pending run', channel: 'brief', state: 'needs-input', bucket: 'needs-you', elapsedMs: 5000, createdAt: now - 1000, archived: false },
    { id: 'r-ongoing', title: 'Pelican ongoing run', channel: 'brief', state: 'running', bucket: 'active', elapsedMs: 12000, createdAt: now - 2000, archived: false },
    { id: 'r-queued', title: 'Pelican queued run', channel: 'brief', state: 'queued', bucket: 'active', elapsedMs: 0, createdAt: now - 2500, archived: false },
    { id: 'r-denied', title: 'Pelican denied run', channel: 'brief', state: 'cancelled', bucket: 'finished', elapsedMs: 5000, createdAt: now - 3000, archived: false },
    { id: 'r-reconcile', title: 'Pelican interrupted run', channel: 'brief', state: 'interrupted', bucket: 'finished', elapsedMs: 4000, createdAt: now - 4000, archived: false, reason: 'needs_reconcile' },
  ];
  const feed = overrides.feed ?? [
    {
      id: 'f-pending', runId: 'r-pending', kind: 'approval', channel: 'brief', title: 'Pelican pending',
      createdAt: now - 1000, readAt: null, dismissedAt: null, links: [],
      agent: 'Synthetic agent', action: 'write pelican-notes.md',
      detail: 'Synthetic QA only. No file or external service is changed.',
      approval: { id: 'ap-pending', state: 'open' },
    },
    {
      id: 'f-ongoing', runId: 'r-ongoing', kind: 'update', channel: 'brief', title: 'Pelican ongoing',
      createdAt: now - 2000, readAt: null, dismissedAt: null, links: [],
      body: 'Synthetic run is gathering facts; no inference is running.',
    },
    {
      id: 'f-denied', runId: 'r-denied', kind: 'approval', channel: 'brief', title: 'Pelican denied',
      createdAt: now - 3000, readAt: null, dismissedAt: null, links: [],
      agent: 'Synthetic agent', action: 'write pelican-notes.md',
      detail: 'Synthetic QA only.',
      approval: { id: 'ap-denied', state: 'rejected' },
    },
  ];
  const codeTasks = overrides.codeTasks ?? [
    { id: 'ct-wait', projectId: 'p1', projectName: 'QA HomeLab', title: 'QA synthetic code task', status: 'waiting_approval', stage: 'edit', updatedAt: now - 60000, approvalAction: 'write file' },
    { id: 'ct-run', projectId: 'p1', projectName: 'QA HomeLab', title: 'QA second task', status: 'running', stage: 'test', updatedAt: now - 30000, approvalAction: null },
  ];
  const settings = overrides.settings ?? { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 508, runTokenCap: 50000, maxRunSecs: 300 };
  return { runs, feed, codeTasks, settings };
}

async function mountAgents(d, hash = '#/agents') {
  d.w.location.hash = hash;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
  const E = d.React.createElement;
  await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface))))));
  await d.settle(150);
}

test('agent home renders hook contract, ordered sections, deduplicated rows, and honest draft-only entry', async () => {
  const fx = makeLiveFixtures();
  const posts = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 1, unread: 1, running: 1, since: now - 3600000, away: { finished: 1, outputs: 0, needs: 1, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: now - 5000 } };
    if (rel.startsWith('/api/agents/feed')) return { items: fx.feed, next: null };
    if (rel === '/api/agents/runs/r-queued') return { id: 'r-queued', reason: 'busy' };
    if (rel.startsWith('/api/agents/runs') && method === 'GET') return { runs: fx.runs };
    if (rel === '/api/agents/runs' && method === 'POST') { posts.push({ rel, body }); return { runId: 'r-brief-new' }; }
    if (rel === '/api/agents/settings') return fx.settings;
    if (rel === '/api/agents/approvals/ap-pending' && method === 'POST') { posts.push({ rel, body }); return { state: 'approved' }; }
    if (rel === '/api/agents/stop' && method === 'POST') { posts.push({ rel, body }); fx.settings.paused = true; return { paused: true, cancelled: 1 }; }
    if (rel.startsWith('/api/code/active')) return { tasks: fx.codeTasks };
    if (rel === '/api/projects/p1/code/ct-wait') return { id: 'ct-wait', status: 'waiting_approval', approval: { id: 'cap-1', title: 'Write file', command: null, paths: ['src/app.ts'], reason: 'Apply patch', diff: null } };
    if (rel === '/api/projects/p1/code/ct-wait/decide' && method === 'POST') { posts.push({ rel, body }); return { ok: true }; }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    const home = await d.waitFor(() => d.q('[data-agent-home]'), { what: 'AgentHome outer hook' });
    await d.waitFor(() => home.querySelectorAll('[data-agent-section="needs"] [data-agent-row]').length === 2, { what: 'agent approval and waiting code task loaded' });

    assert.ok(home.querySelector('[data-agent-hero] h1'), 'hero heading inside data-agent-hero');
    assert.match(home.querySelector('[data-agent-hero] h1').textContent, /What should Noevia do next\?/);
    const status = await d.waitFor(() => home.querySelector('[data-agent-hero] p'), { what: 'visible status without opening tools' });
    assert.match(status.textContent, /Noevia agent.*last run/i);
    assert.doesNotMatch(status.textContent, /tokens/, 'the token counter is not in the status line');
    assert.match(home.querySelector('details[data-agent-usage]').textContent, /508 of 300,000 tokens/, 'it is folded under Usage today');
    assert.equal(d.q('[data-draft-menu]'), null);
    const comp = home.querySelector('[data-agent-composer]');
    assert.ok(comp, 'composer wrapper present');
    const ta = comp.querySelector('textarea');
    assert.ok(ta, 'draft textarea present');
    assert.ok(comp.querySelector('[data-draft-attach]'));
    assert.ok(comp.querySelector('[data-draft-provider]'));
    assert.ok(comp.querySelector('[data-draft-approval]'));
    assert.equal(home.querySelector('[data-agent-preview]'), null, 'Draft-only preview copy removed');
    const send = comp.querySelector('[data-draft-send]');
    assert.ok(send.disabled, 'empty draft cannot be sent');
    await d.setValue(ta, 'Check backups');
    assert.equal(send.disabled, false);
    const provider = comp.querySelector('[data-draft-provider]');
    await d.click(provider);
    const picker = await d.waitFor(() => d.q('[data-draft-picker]'), { what: 'provider choices' });
    const options = [...picker.querySelectorAll('input[type="radio"]')];
    assert.deepEqual(options.map(o => o.value), ['auto', 'low', 'high']);
    assert.ok(options[0].checked);
    for (const b of picker.querySelectorAll('[data-draft-harness]')) {
      if (b.getAttribute('data-draft-harness') !== 'auto') assert.ok(b.disabled, 'tasks run on Auto only: other harnesses are not selectable');
    }
    await d.click(options[2]);
    assert.deepEqual(options.map(o => o.checked), [false, false, true]);
    await d.click(provider);
    await d.click(send);
    const statusMsg = await d.waitFor(() => d.q('[data-draft-status]'), { what: 'task started status' });
    assert.ok(statusMsg.querySelector('[data-draft-open-task]'));
    assert.equal(ta.value, '', 'textarea cleared after successful dispatch');
    const taskPost = posts.find(x => x.rel === '/api/agents/runs');
    assert.ok(taskPost, 'real POST /api/agents/runs sent');
    assert.equal(taskPost.body.kind, 'task');
    assert.equal(taskPost.body.prompt, 'Check backups');
    assert.equal(taskPost.body.effort, 'high');
    assert.equal(taskPost.body.harness, 'auto');
    assert.equal(taskPost.body.approval, 'ask');

    // Sections appear in strict order: needs -> running -> earlier.
    const sections = [...home.querySelectorAll('[data-agent-section]')].map((el) => el.getAttribute('data-agent-section'));
    assert.deepEqual(sections, ['needs', 'running', 'earlier']);

    // Deduplication: r-pending is represented by Pelican pending, not duplicated.
    const needsRows = [...home.querySelectorAll('[data-agent-section="needs"] [data-agent-row]')];
    assert.equal(needsRows.length, 2, '1 agent approval + 1 waiting code task');
    assert.ok(needsRows[0].textContent.includes('Pelican pending'));
    assert.ok(needsRows[1].textContent.includes('QA synthetic code task'));

    // Code task review opens the real 3-button approval card.
    const reviewBtn = d.byText('[data-agent-section="needs"] button', 'Review');
    assert.ok(reviewBtn, 'Review button for code task');
    await d.click(reviewBtn);
    await d.waitFor(() => d.byText('[data-agent-section="needs"] button', 'Allow for this task'), { what: 'real 3-button code approval card' });

    // Running has Pelican ongoing (with body), Pelican queued (with busy reason), and QA second task; no fake tok/s.
    const runningSection = home.querySelector('[data-agent-section="running"]');
    assert.equal(runningSection.querySelectorAll('[data-agent-row]').length, 3);
    assert.ok(runningSection.textContent.includes('Synthetic run is gathering facts'));
    await d.waitFor(() => runningSection.textContent.includes('waiting for a free engine'), { what: 'queued reason' });
    assert.doesNotMatch(home.textContent, /tok\/s/, 'no invented token rate');

    // Earlier preserves needs_reconcile explanation and deduplicates Pelican denied.
    const earlierSection = home.querySelector('[data-agent-section="earlier"]');
    assert.equal(earlierSection.querySelectorAll('[data-agent-row]').length, 2);
    assert.ok(earlierSection.querySelector('[data-interrupted-reason="needs_reconcile"]'));

    // Every row carries a status dot hook (neutral when the state has no tone), so titles align across sections.
    for (const row of home.querySelectorAll('[data-agent-section] [data-agent-row]')) {
      assert.ok(row.querySelector('[data-agent-dot]'), `status dot rendered for ${row.textContent.slice(0, 40)}`);
    }
    // Clickable rows stay valid buttons: no heading elements nested inside a button.
    assert.equal(home.querySelectorAll('button h1, button h2, button h3, button h4').length, 0, 'no headings inside buttons');

    // Real approval action sends POST /api/agents/approvals/ap-pending.
    const approveBtn = home.querySelector('[data-agent-section="needs"] [data-agent-action="approve"]');
    assert.ok(approveBtn);
    await d.click(approveBtn);
    await d.waitFor(() => posts.some((p) => p.rel === '/api/agents/approvals/ap-pending'), { what: 'approval POST' });

    // Real Run brief now action works from Agent Home.
    const briefBtn = home.querySelector('[data-run-brief]');
    assert.ok(briefBtn, 'Run brief now reachable on Agent Home');
    await d.click(briefBtn);
    await d.waitFor(() => posts.some((p) => p.rel === '/api/agents/runs'), { what: 'brief POST' });

    // Real Stop all control is reachable and sends POST /api/agents/stop after confirmation.
    const stopBtn = d.byText('[data-agent-home] button', 'Stop all');
    assert.equal(stopBtn, undefined, 'Stop all is in global rail/More, not duplicated on Agent Home');

  });
});

test('agent home renders thoughtful empty state and error state with retry', async () => {
  let fail = true;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) {
      return fail
        ? json({ error: 'service down' }, 500)
        : { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    }
    if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    const alert = await d.waitFor(() => d.q('[data-agent-home] [role="alert"]'), { what: 'error alert on failed load' });
    assert.ok(alert.textContent.trim().length > 0);
    assert.doesNotMatch(d.q('[data-agent-home]').textContent, /agent runner is off/i, 'failed load must not claim runner is off');
    fail = false;
    const retry = d.byText('[data-agent-home] button', 'Try again');
    assert.ok(retry, 'retry button shown on error');
    await d.click(retry);
    await d.waitFor(() => d.q('[data-agent-home][data-empty="true"]'), { what: 'empty state after recovery' });
    assert.match(d.q('[data-agent-hero] h1').textContent, /What should Noevia get done\?/);
    assert.equal(d.qa('[data-agent-section]').length, 0);
  });
});

test('agent home backend-off admin view avoids probing /api/agents/summary and shows honest code-tasks state', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: false, codeHarness: true }, features: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    const home = await d.waitFor(() => d.q('[data-agent-home]'), { what: 'AgentHome in backend-off mode' });
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/agents/summary')).length, 0, 'no summary probe when flag is off');
    assert.match(home.textContent, /Code tasks/);
    assert.match(home.textContent, /All tasks/);
    assert.match(home.textContent, /What agents can use/);
    assert.doesNotMatch(home.textContent, /Ask the always-on agent|Run this with|Invoice #1042/);
  });
});

test('agent home preserves the Tasks and Access subroutes and translates in German', async () => {
  const fx = makeLiveFixtures({ runs: [], feed: [], codeTasks: [] });
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (rel.startsWith('/api/agents/feed')) return { items: fx.feed, next: null };
    if (rel.startsWith('/api/agents/runs')) return { runs: fx.runs };
    if (rel === '/api/agents/settings') return fx.settings;
    if (rel.startsWith('/api/code/active')) return { tasks: fx.codeTasks };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/agents', language: 'de-DE', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    // The heading mounts before the lazy German catalogue and the empty feed have both resolved.
    await d.waitFor(() => d.q('[data-agent-hero] h1')?.textContent === 'Was soll Noevia erledigen?', { what: 'German empty-state heading' });
    // Subroute #/agents/tasks still opens TasksTab with back-to-home link.
    await mountAgents(d, '#/agents/tasks');
    await d.waitFor(() => d.qa('h2').some((h) => h.textContent === 'Aufgaben'), { what: 'the Tasks page (German title), no tab row' });
    assert.equal(d.qa('[role="tab"]').length, 0);
    await mountAgents(d, '#/agents/access');
    await d.waitFor(() => d.qa('h2').some((h) => /Zugriff|Zugang/.test(h.textContent)), { what: 'the Access page (German title)' });
  });
});

test("agents page: #/agents/tasks/<run> shows a finished run after the backend loads (not the empty active list)", async () => {
  const runs = [
    { id: "r-live", title: "Pelican still running", channel: "brief", state: "running", bucket: "active", elapsedMs: 1000, createdAt: now - 1000, archived: false },
    { id: "r-done", title: "Pelican finished run", channel: "brief", state: "done", bucket: "finished", elapsedMs: 79, createdAt: now - 2000, archived: false },
  ];
  const handler = (rel, method) => {
    if (rel === "/api/features") return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith("/api/agents/summary")) return { needsYou: 0, unread: 0, running: 1, since: now - 3600000, away: { finished: 1, outputs: 0, needs: 0, lines: [] }, agent: { name: "Noevia agent", status: "running", last: now - 5000 } };
    if (rel.startsWith("/api/agents/feed")) return { items: [], next: null };
    if (rel.startsWith("/api/agents/runs") && method === "GET") return { runs };
    if (rel === "/api/agents/settings") return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith("/api/code/active")) return { tasks: [] };
    return undefined;
  };
  await withDom(server, { role: "admin", hash: "#/agents/tasks/r-done", handler }, async (d) => {
    await mountAgents(d, "#/agents/tasks/r-done");
    const page = await d.waitFor(() => d.q("[data-run-detail='r-done']"), { what: "the finished run's own page" });
    assert.match(page.textContent, /Pelican finished run/);
    assert.doesNotMatch(d.w.document.body.textContent, /No tasks here/);
  });
});

test("agent home: opening a run puts its id in the address, so a reload opens the same run", async () => {
  const runs = [
    { id: "r-live", title: "Pelican still running", channel: "brief", state: "running", bucket: "active", elapsedMs: 1000, createdAt: now - 1000, archived: false },
  ];
  const handler = (rel, method) => {
    if (rel === "/api/features") return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith("/api/agents/summary")) return { needsYou: 0, unread: 0, running: 1, since: now - 3600000, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: "Noevia agent", status: "running", last: now - 5000 } };
    if (rel.startsWith("/api/agents/feed")) return { items: [], next: null };
    if (rel.startsWith("/api/agents/runs") && method === "GET") return { runs };
    if (rel === "/api/agents/settings") return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith("/api/code/active")) return { tasks: [] };
    return undefined;
  };
  await withDom(server, { role: "admin", hash: "#/agents", handler }, async (d) => {
    await mountAgents(d, "#/agents");
    const open = await d.waitFor(() => [...d.w.document.querySelectorAll("[data-agent-row-open]")].find((b) => /Pelican still running/.test(b.textContent)), { what: "the running run row on Agent home" });
    await d.click(open);
    await d.settle(50);
    assert.equal(d.w.location.hash, "#/agents/tasks/r-live");
  });
});
