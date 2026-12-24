'use strict';
// L38 PR 5 "Agents easy home": one page. The real task composer (project optional, the approval really sent), Needs you, Running, Recent, and a
// Personas card and a Workflows card. No tabs, no activity heatmap, no channels, no Briefing hub menu. The schedule is one line that reads the
// stored time zone and never writes it back (L38-003: the old card swapped the stored UTC for the browser zone, so any Save moved the brief).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const srcPath = require('./src-path.cjs');
const V2 = srcPath('v2');
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const SETTINGS = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
const SUMMARY = { needsYou: 0, unread: 0, running: 1, since: now - 3600000, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'running', last: now - 5000 } };
const RUNS = [
  { id: 'r-live', title: 'Pelican still running', channel: 'brief', state: 'running', bucket: 'active', elapsedMs: 1000, createdAt: now - 1000, archived: false },
  { id: 'r-done', title: 'Pelican finished run', channel: 'brief', state: 'done', bucket: 'finished', elapsedMs: 4000, createdAt: now - 9000, archived: false },
];

/** A server with real-shaped data. `schedule` answers the briefing schedule; the PUTs and run POSTs are recorded. */
function makeServer({ schedule = { enabled: true, hour: 8, minute: 0, timezone: 'UTC' }, flags = { agents: true }, assistants = false, runs = RUNS, feed = [], settings = SETTINGS } = {}) {
  const writes = [];
  const posts = [];
  const state = { settings };
  const handler = async (rel, method, body) => {
    if (rel === '/api/features') return { flags, features: [] };
    if (rel === '/api/specialists') return assistants ? { specialists: [] } : undefined;
    if (rel === '/api/spaces') return undefined;
    if (rel.startsWith('/api/agents/summary')) return SUMMARY;
    if (rel.startsWith('/api/agents/feed')) return { items: feed, next: null };
    if (rel.startsWith('/api/agents/briefing/schedule')) { if (method !== 'GET') writes.push({ rel, method, body }); return { schedule }; }
    if (rel === '/api/agents/runs' && method === 'POST') { posts.push({ rel, body }); return { runId: 'run-new' }; }
    if (rel.startsWith('/api/agents/runs') && method === 'GET') { if (state.hold) await state.hold; return { runs: typeof runs === 'function' ? runs() : runs }; }
    if (rel === '/api/agents/settings') return state.settings;
    if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (rel.startsWith('/api/agents/audit')) return { entries: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    return undefined;
  };
  return { handler, writes, posts, state };
}

async function mountAgents(d, hash = '#/agents') {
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
  const shell = { isMobile: false, isTablet: false, inspectorOpen: true, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
  const E = d.React.createElement;
  await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(AreasProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface)))))));
  await d.settle(200);
}

// ── Source rules ───────────────────────────────────────────────────────────────────────

test('the Agents source has no tabs, activity heatmap, channel pills, layout menu or stream/console views', () => {
  const src = read('surfaces', 'Agents.tsx');
  assert.doesNotMatch(src, /AGENT_TABS|<TabsTrigger value="feed"|AgentActivityCard|ChannelPills|AgentModeMenu|StreamView|ConsoleView|BackgroundDots|OutputsTab|BriefingScheduleCard|layout\.agentMode/);
  assert.equal(fs.existsSync(path.join(V2, 'surfaces', 'AgentActivityCard.tsx')), false, 'the heatmap file is gone');
});

test('the Settings layout page no longer offers an "Agent workspace mode" picker for a layout that is gone', () => {
  assert.doesNotMatch(read('shell', 'SettingsPage.tsx'), /Agent workspace mode|AgentModePicker/);
});

test('the Remote browser probe waits for Agents to be available (no 404 on an account without Agents)', () => {
  const src = read('surfaces', 'Agents.tsx');
  assert.match(src, /export function useRemoteBrowserEnabled\(available = true\)/);
  assert.match(src, /if \(!available\) \{ setEnabled\(false\); return undefined; \}/);
});

test('dead code is gone: the agent-mode layout setting, markRead; Tasks (rail and phone tab) opens the task list, not the home page', () => {
  assert.doesNotMatch(read('shell', 'layout-model.ts'), /AGENT_MODES|agentMode|AgentMode/);
  assert.doesNotMatch(read('data', 'agents-api.ts'), /markRead|markFeedRead/);
  assert.match(read('shell', 'Rail.tsx'), /label=\{t\('rail\.agent\.tasks'\)\}[\s\S]{0,200}onClick=\{\(\) => nav\('agents', 'tasks'\)\}/, 'the rail Tasks row opens #/agents/tasks');
  assert.match(read('shell', 'Rail.tsx'), /nav\('agents', 'tasks'\)/, 'the Tasks row (rail and the phone drawer, which draws the same list) opens #/agents/tasks');
  assert.match(read('shell', 'AppShell.tsx'), /!onAgentsHome && navSurface !== 'code' && <Later fallback=\{null\}><ActiveTasksBanner \/>/, 'the active-tasks banner does not repeat the Agents page\'s own Needs you rows');
});

test('the dead HarnessChooser and the GenUi experimental prop are gone', () => {
  assert.doesNotMatch(read('surfaces', 'AgentHarnesses.tsx'), /HarnessChooser|function HarnessRow/);
  assert.doesNotMatch(read('genui', 'Renderer.tsx'), /experimental/);
});

test('"Task started" and "Open task" have a space between them', () => {
  assert.match(read('surfaces', 'AgentDraft.tsx'), /\{t\('agents\.draft\.started'\)\}\{' '\}/);
});

// ── The page ──────────────────────────────────────────────────────────────────────────────────

test('#/agents is the Everything feed + single right Tasks panel: no tabs, no heatmap, no channels, no layout menu, no "UTC"', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'single Tasks panel' });
    await d.waitFor(() => panel.querySelector('[data-tasks-panel-row="r-live"]'), { what: 'the running row in Tasks panel' });
    assert.ok(d.q('[data-everything-feed]'), 'centre renders Everything feed');
    assert.equal(d.qa('[data-agent-section="needs"], [data-agent-section="running"], [data-agent-section="earlier"]').length, 0, 'no duplicate task lists in centre');
    assert.equal(d.qa('[data-agent-composer]').length, 1, 'one composer');
    assert.equal(d.qa('[role="tablist"]').length, 0, 'no tabs');
    assert.equal(d.qa('[data-agent-activity]').length, 0, 'no activity heatmap');
    assert.equal(d.qa('[data-channel-pill], [data-agent-channels]').length, 0, 'no channel pills');
    assert.equal(d.qa('[aria-label^="Agent workspace mode"]').length, 0, 'no Briefing hub menu');
    const text = d.text();
    for (const bad of ['UTC', 'Stream', 'Console', 'Outputs', 'Briefing hub']) assert.ok(!text.includes(bad), `"${bad}" must not appear on #/agents`);
    await d.click(panel.querySelector('[data-tasks-accordion="resolved"]'));
    await d.settle(50);
    assert.ok(panel.querySelector('[data-tasks-panel-row="r-done"]'), 'finished run under Resolved');
  });
});

test('a task starts with no project: the request carries the approval mode and no project field', async () => {
  const { handler, posts } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const plus = await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu' });
    await d.click(plus);
    assert.match((await d.waitFor(() => d.q('[data-draft-approval]'), { what: 'approval label' })).textContent, /Ask first/);
    await d.click(plus);
    const box = await d.waitFor(() => d.q('textarea#agent-home-draft'), { what: 'the task box' });
    await d.setValue(box, 'Tidy the downloads folder');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => posts.length === 1, { what: 'the task request' });
    assert.equal(posts[0].body.kind, 'task');
    assert.equal(posts[0].body.approval, 'ask', 'the approval shown ("Ask first") is the approval sent');
    assert.ok(!('projectId' in posts[0].body) && !('project' in posts[0].body), 'no project is needed or sent');
  });
});

test('Tasks panel rows open the run detail page', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'Tasks panel' });
    await d.click(panel.querySelector('[data-tasks-accordion="resolved"]'));
    const open = await d.waitFor(() => panel.querySelector('[data-tasks-row-open="r-done"]'), { what: 'the Resolved row' });
    await d.click(open);
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/agents/tasks/r-done');
  });
});

test('#/agents/tasks/<run> is the run\'s own page: its title and state, a way back, no tab row; #/agents/tasks is the list', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents/tasks/r-done', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks/r-done');
    const page = await d.waitFor(() => d.q('[data-run-detail="r-done"]'), { what: 'the run page' });
    assert.match(d.q('[data-run-detail-title]').textContent, /Pelican finished run/);
    assert.equal(d.q('[data-run-detail-state]').getAttribute('data-run-detail-state'), 'done');
    assert.ok(page.querySelector('[data-run-timeline]'), 'the run\'s timeline is on the page');
    assert.equal(d.qa('[role="tablist"]').length, 0, 'no tabs');
    const back = d.qa('button').find((b) => /Agent home/.test(b.textContent));
    assert.ok(back, 'a back button');
    await d.click(back);
    await d.settle(30);
    assert.equal(d.w.location.hash, '#/agents');
  });
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks');
    await d.waitFor(() => d.qa('ul[aria-label] li').length >= 1, { what: 'the task list' });
    assert.equal(d.q('[data-run-detail]'), null, 'the list is not the run page');
  });
});

// A brief with three points: the old Feed showed every one; the home row shows one line, so the run's page must show all three (L0 review of #3962).
const BRIEF = { id: 'f-brief', kind: 'briefing', runId: 'r-done', channel: 'brief', createdAt: now - 5000, title: 'Morning brief', points: ['First point alpha', 'Second point beta', 'Third point gamma'], links: [{ id: 'r-live', title: 'Pelican still running', state: 'running' }], readAt: null, dismissedAt: null };

test('opening a brief run link shows the whole result: all 3 points of a brief, its run links, and the run\'s timeline', async () => {
  const { handler } = makeServer({ feed: [BRIEF] });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const card = await d.waitFor(() => d.q('[data-feed-card="briefing"][data-feed-id="f-brief"]'), { what: 'the brief card in the feed' });
    assert.match(card.textContent, /First point alpha/, 'feed card shows brief summary');
    const open = card.querySelector('[data-feed-task-link="r-done"]');
    assert.ok(open, 'inline inspect link on the brief card');
    await d.click(open);
    await d.waitFor(() => d.q('[data-run-detail="r-done"]'), { what: 'the run page' });
    const points = d.qa('[data-run-detail-point]').map((p) => p.textContent);
    assert.deepEqual(points, ['First point alpha', 'Second point beta', 'Third point gamma'], 'every point of the brief');
    const link = d.q('[data-run-detail-link="r-live"]');
    assert.ok(link && /Pelican still running/.test(link.textContent), 'the brief\'s run link');
    assert.ok(d.q('[data-run-timeline]'), 'the timeline is there');
    await d.click(link);
    await d.settle(30);
    assert.equal(d.w.location.hash, '#/agents/tasks/r-live', 'a link opens that run');
  });
});

test('a result with no run behind it displays in full in the feed and opens at its address; an unknown id says so', async () => {
  const alert = { id: 'f-alert', kind: 'alert', channel: 'mail', createdAt: now - 7000, title: 'Disk almost full', body: 'The backup disk is at 91 percent.\nFree some space soon.', source: 'Monitor', links: [], readAt: null, dismissedAt: null };
  const { handler } = makeServer({ feed: [alert] });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const card = await d.waitFor(() => d.q('[data-feed-card="alert"][data-feed-id="f-alert"]'), { what: 'the standalone alert card' });
    assert.match(card.textContent, /91 percent\.\s*Free some space soon\./, 'the whole body is visible inline');
  });
  await withDom(server, { role: 'admin', hash: '#/agents/tasks/f-alert', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks/f-alert');
    await d.waitFor(() => d.q('[data-run-detail="f-alert"]'), { what: 'the result page' });
    assert.match(d.q('[data-run-detail-result]').textContent, /91 percent\.\s*Free some space soon\./, 'the whole body');
  });
  await withDom(server, { role: 'admin', hash: '#/agents/tasks/nope', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks/nope');
    const note = await d.waitFor(() => d.q('[data-run-detail-missing]') && /isn't here any more/.test(d.q('[data-run-detail-missing]').textContent) ? d.q('[data-run-detail-missing]') : null, { what: 'the not-found note' });
    assert.ok(note);
  });
});

test('no "#channel" text leaks into Tasks panel rows or feed cards', async () => {
  const { handler } = makeServer({ runs: [...RUNS, { id: 'r-q', title: 'Queued thing', channel: 'tasks', state: 'queued', bucket: 'active', elapsedMs: 0, createdAt: now - 500, archived: false }] });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.qa('[data-tasks-panel-row]').length >= 2, { what: 'the Tasks panel rows' });
    const rows = d.qa('[data-tasks-panel-row], [data-feed-card]').map((r) => r.textContent).join(' | ');
    assert.ok(!/#(tasks|brief)/.test(rows), `a channel name leaked into a row: ${rows}`);
  });
});

test('no token counter clutter is shown on the Everything feed', async () => {
  const { handler } = makeServer();
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.q('[data-everything-feed]'), { what: 'Everything feed' });
    assert.ok(!/tokens/i.test(d.q('[data-everything-feed]').textContent), 'the feed stays calm without token counters');
  });
});

test('every row on All tasks opens that run\'s page, an archived run too (no "Show unfinished" needed)', async () => {
  const archived = { id: 'r-arch', title: 'Pelican archived run', channel: 'brief', state: 'done', bucket: 'finished', elapsedMs: 3000, createdAt: now - 99000, archived: true };
  const { handler } = makeServer({ runs: [...RUNS, archived], feed: [{ id: 'f-arch', kind: 'update', runId: 'r-arch', channel: 'brief', createdAt: now - 98000, title: 'Archived update', body: 'The archived result, in full.', links: [], readAt: null, dismissedAt: null }] });
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks');
    const seg = await d.waitFor(() => d.qa('[role="radio"], [role="tab"], button').find((b) => /^Archived$/.test(b.textContent.trim())), { what: 'the Archived filter' });
    await d.click(seg);
    const row = await d.waitFor(() => d.qa('ul[aria-label] li button').find((b) => /Pelican archived run/.test(b.textContent)), { what: 'the archived row' });
    // The row's actions menu carries an "Open run" item too, and it opens the same page.
    const menuBtn = d.q('[data-run-actions="r-arch"]');
    await d.act(async () => { menuBtn.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const item = await d.waitFor(() => d.qa('[role="menuitem"]').find((m) => /Open run/.test(m.textContent)), { what: 'the Open run menu item' });
    await d.click(item);
    await d.waitFor(() => d.q('[data-run-detail="r-arch"]'), { what: 'the page opened from the menu' });
    assert.equal(d.w.location.hash, '#/agents/tasks/r-arch');
    d.w.location.hash = '#/agents/tasks';
    await d.click(await d.waitFor(() => d.qa('button, [role="radio"]').find((b) => /^Archived$/.test(b.textContent.trim())), { what: 'the Archived filter again' }));
    const row2 = await d.waitFor(() => d.qa('ul[aria-label] li button').find((b) => /Pelican archived run/.test(b.textContent)), { what: 'the archived row again' });
    await d.click(row2);
    await d.waitFor(() => d.q('[data-run-detail="r-arch"]'), { what: 'the archived run\'s page' });
    assert.equal(d.w.location.hash, '#/agents/tasks/r-arch');
    assert.match(d.q('[data-run-detail-result]').textContent, /The archived result, in full\./);
  });
});

test('"Open task" right after a task starts never says the task is gone: the page reads the lists again first', async () => {
  const state = { fresh: false };
  const fresh = { id: 'run-new', title: 'Tidy the downloads folder', channel: 'tasks', state: 'running', bucket: 'active', elapsedMs: 100, createdAt: now, archived: false };
  const { handler, state: srv } = makeServer({ runs: () => (state.fresh ? [...RUNS, fresh] : RUNS) });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    await d.setValue(await d.waitFor(() => d.q('textarea#agent-home-draft'), { what: 'the task box' }), 'Tidy the downloads folder');
    await d.click(d.q('[data-draft-send]'));
    const open = await d.waitFor(() => d.q('[data-draft-open-task]'), { what: 'the started notice' });
    // The server lists the new run from the next read on, but that read is held open: while it is out the page must say it is reading, never that the task is gone.
    state.fresh = true;
    let release; srv.hold = new Promise((r) => { release = r; });
    await d.click(open);
    await d.waitFor(() => d.q('[data-run-detail-missing]'), { what: 'the reading note' });
    await d.settle(100);
    assert.match(d.q('[data-run-detail-missing]').textContent, /Reading/, 'while the lists are being read it says Reading…');
    assert.ok(!/isn't here any more/.test(d.q('[data-run-detail-missing]').textContent), 'it must not say the task is gone while reading');
    srv.hold = null; release();
    const outcome = await d.waitFor(() => {
      const missing = d.q('[data-run-detail-missing]');
      if (missing && /isn't here any more/.test(missing.textContent)) return 'gone';
      return d.q('[data-run-detail="run-new"]') ? 'page' : null;
    }, { what: 'the run page or the not-found note' });
    assert.equal(outcome, 'page', 'it showed "isn\'t here any more" for a task that was just started');
  });
});

test('the old Feed and Outputs addresses land on the home page, not on a tab', async () => {
  const { handler } = makeServer();
  for (const hash of ['#/agents/feed', '#/agents/outputs']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await mountAgents(d, hash);
      await d.waitFor(() => d.q('[data-agent-home]'), { what: `home at ${hash}` });
      assert.equal(d.qa('[role="tablist"]').length, 0);
    });
  }
});

test('picked "Approve for me", then full auto is turned off: the label says "Ask first" and the request sends ask', async () => {
  const { handler, posts, state } = makeServer({ settings: { ...SETTINGS, fullAuto: true } });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const plus = await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu' });
    await d.click(plus);
    await d.click(await d.waitFor(() => d.q('[data-draft-approval-choice="auto"]'), { what: 'the choices' }));
    assert.equal(d.q('[data-draft-approval]').getAttribute('data-draft-approval'), 'auto', 'the pick shows');
    // The server turns full auto off; the page learns it on its next read.
    state.settings = { ...SETTINGS, fullAuto: false };
    d.w.dispatchEvent(new d.w.Event('noevia:agents-changed'));
    await d.waitFor(() => d.q('span[data-draft-approval="ask"]'), { what: 'the plain "Ask first" label' });
    assert.match(d.q('[data-draft-approval]').textContent, /Ask first/);
    await d.click(plus);
    await d.setValue(d.q('textarea#agent-home-draft'), 'Summarise my week');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => posts.length === 1, { what: 'the request' });
    assert.equal(posts[0].body.approval, 'ask', 'the approval sent is the approval shown');
  });
});

// ── The schedule line ───────────────────────────────────────────────────────────────────────────

/** The clock time (the viewer's own zone, whatever it is) of `hour:minute` UTC today: what the line must show for a schedule stored in UTC or, shifted, in another zone. */
async function clockOfUtc(d, hour, minute) {
  const { formatClock } = await d.ssr('/src/v2/i18n/format.ts');
  const n = new Date();
  return formatClock(new Date(Date.UTC(n.getFullYear(), n.getMonth(), n.getDate(), hour, minute)));
}

test('the schedule is one line, read from the STORED zone onto the viewer\'s clock, with no editor and no write', async () => {
  // Stored 08:00 UTC. The old card showed "8" labelled UTC, kept the browser zone when the stored one was UTC, and a Save wrote that zone back.
  const { handler, writes } = makeServer({ schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC' } });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const line = await d.waitFor(() => d.q('[data-briefing-line]'), { what: 'the schedule line' });
    assert.equal(line.textContent, `Daily brief · ${await clockOfUtc(d, 8, 0)} your time`);
    assert.equal(d.qa('[data-briefing-schedule], [data-briefing-hour], [data-briefing-minute], [data-briefing-save], [data-briefing-enabled]').length, 0, 'no edit control (editing waits for its own page)');
    assert.ok(!d.text().includes('UTC'));
  });
  assert.deepEqual(writes, [], 'nothing was written back: the stored zone is untouched');
  // A stored zone that is not UTC is read as that zone (Kolkata has no summer time): 08:00 there is 02:30 UTC, not 08:00 on the viewer's clock.
  const kolkata = makeServer({ schedule: { enabled: true, hour: 8, minute: 0, timezone: 'Asia/Kolkata' } });
  await withDom(server, { role: 'admin', hash: '#/agents', handler: kolkata.handler }, async (d) => {
    await mountAgents(d);
    const line = await d.waitFor(() => d.q('[data-briefing-line]'), { what: 'the schedule line' });
    assert.equal(line.textContent, `Daily brief · ${await clockOfUtc(d, 2, 30)} your time`);
  });
  assert.deepEqual(kolkata.writes, []);
});

test('a switched-off schedule says so in the same line', async () => {
  const { handler } = makeServer({ schedule: { enabled: false, hour: 8, minute: 0, timezone: 'UTC' } });
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountAgents(d);
    const line = await d.waitFor(() => d.q('[data-briefing-line]'), { what: 'the schedule line' });
    assert.equal(line.textContent, 'Daily brief · off');
  });
});

test('a schedule that is not every day says which days ("Weekdays · 13:30 your time"), never "Daily brief"', async () => {
  const cases = [
    [[1, 2, 3, 4, 5], /^Weekdays · .* your time$/],
    [[0, 6], /^Weekends · .* your time$/],
    [[1, 3], /^Mon.*Wed · .* your time$/],
    [[0, 1, 2, 3, 4, 5, 6], /^Daily brief · .* your time$/],
  ];
  for (const [days, want] of cases) {
    const { handler } = makeServer({ schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC', days } });
    await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
      await mountAgents(d);
      const line = await d.waitFor(() => d.q('[data-briefing-line]'), { what: 'the schedule line' });
      assert.match(line.textContent, want, `days ${days.join(',')}`);
    });
  }
});

// ── Personas and Workflows shortcuts inside + menu ─────────────────────────────────────────────────

test('Personas and Workflows shortcuts show inside + menu only where the server has them, and open their pages', async () => {
  {
    const { handler } = makeServer({ assistants: true, flags: { agents: true, workspaceN8n: true } });
    await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
      await mountAgents(d);
      await d.click(await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu' }));
      await d.waitFor(() => d.q('[data-agent-card="personas"]'), { what: 'the Personas item' });
      const workflows = await d.waitFor(() => d.q('[data-agent-card="workflows"]'), { what: 'the Workflows item' });
      await d.click(workflows);
      await d.settle(30);
      assert.equal(d.w.location.hash, '#/agents/workflows');
      d.w.location.hash = '#/agents';
      await d.settle(80);
      await d.click(await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu again' }));
      await d.click(await d.waitFor(() => d.q('[data-agent-card="personas"]'), { what: 'the Personas item again' }));
      await d.settle(30);
      assert.equal(d.w.location.hash, '#/assistants');
    });
  }
  {
    const { handler } = makeServer({ assistants: false, flags: { agents: true } });
    await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
      await mountAgents(d);
      await d.click(await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu' }));
      await d.waitFor(() => d.q('[data-bare-menu]'), { what: 'menu open' });
      assert.equal(d.qa('[data-agent-card]').length, 0, 'neither item is offered without the server saying so');
    });
  }
});
