'use strict';
// L38 PR 1 "Remove fake controls from production": the Agents sample composer, run, project picker, routines, access rules and "+ New channel",
// the Chat sample rows, the Vault sample notes and the disabled + menu items are gone; Remote browser shows only when the server says it is on;
// a task starts with no project and its approval mode is really sent; the rail no longer sends agents requests that can only 404.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const srcPath = require('./src-path.cjs');
const V2 = srcPath('v2');
const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const AGENT_SETTINGS = { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
const SUMMARY = { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };

/** A server that answers every /api/agents route with real-shaped, empty data; `extra` may answer first. */
function agentsServer({ browser = { enabled: false, sessions: [] }, settings = AGENT_SETTINGS, extra } = {}) {
  const posts = [];
  const handler = (rel, method, body) => {
    const early = extra && extra(rel, method, body);
    if (early !== undefined) return early;
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return SUMMARY;
    if (rel.startsWith('/api/agents/runs') && method === 'POST') { posts.push({ rel, body }); return new Response(JSON.stringify({ runId: 'run-1' }), { status: 202, headers: { 'content-type': 'application/json' } }); }
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel.startsWith('/api/agents/feed')) return { items: [] };
    if (rel.startsWith('/api/agents/settings')) return settings;
    if (rel.startsWith('/api/agents/outputs')) return { outputs: [] };
    if (rel === '/api/agents/browser/sessions') return browser;
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC' } };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    return {};
  };
  return { handler, posts };
}

async function mountAgents(d, { unfinished = true } = {}) {
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedOverride } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  const shell = { setInspectorOpen() {}, inspectorOpen: true, openSettings() {}, layout: { preset: 'standard', rail: [], agentRail: [] } };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedOverride, { value: unfinished },
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(ShellContext.Provider, { value: shell },
              h(AgentsSurface, null)))))));
  await d.settle();
}

// ── Source rules ────────────────────────────────────────────────────────────────

test('no file under src/v2 imports the mock data, and data/mock.ts is gone', () => {
  assert.equal(fs.existsSync(path.join(V2, 'data', 'mock.ts')), false);
  const offenders = walk(V2).filter((f) => /\.(ts|tsx)$/.test(f)).filter((f) => /from '(?:\.\.?\/)+(?:data\/)?mock'/.test(fs.readFileSync(f, 'utf8')));
  assert.deepEqual(offenders.map((f) => path.relative(V2, f)), []);
});

test('no Sample or Preview badge and no sample-only strings are left in the Agents, Chat, Projects, Composer or Renderer sources', () => {
  for (const f of ['surfaces/Agents.tsx', 'surfaces/Chat.tsx', 'surfaces/Projects.tsx', 'components/Composer.tsx', 'genui/Renderer.tsx']) {
    const src = read(...f.split('/'));
    assert.doesNotMatch(src, /agents\.sample\./, `${f} still uses a sample string`);
    assert.doesNotMatch(src, /chat\.sample|chat\.genui\.preview/, `${f} still uses a sample or preview string`);
    assert.doesNotMatch(src, /\b(?:HomeLab|SUGGESTED_CONNECTORS|ROUTINES|PROVIDERS)\b/, `${f} still names a mock list`);
  }
  assert.doesNotMatch(read('surfaces', 'Agents.tsx'), /RunView|FlowGate|ApprovalChip|onAddChannel|New channel|PROJECTS\b/);
  assert.doesNotMatch(read('components', 'Composer.tsx'), /Not available in v2 yet|From the vault|Connectors \(MCP\)/);
});

test('the unfinished switch no longer shows a surface or a rail action by itself', () => {
  const { surfaceVisible } = require(path.join(V2, 'lib', 'unfinished-model.ts'));
  const none = { unfinished: true, agentsAvailable: false, isAdmin: false, diaryEnabled: true };
  assert.equal(surfaceVisible('agents', none), false, 'Agents with the switch on but no backend and no admin role has nothing real to show');
  assert.equal(surfaceVisible('agents', { ...none, agentsAvailable: true }), true);
  assert.equal(surfaceVisible('agents', { ...none, isAdmin: true }), false, 'an administrator alone does not get Agents: the server must say it is on for the account (L38-063, PR 2)');
  const model = read('lib', 'unfinished-model.ts');
  assert.doesNotMatch(model, /quickActionVisible|'scheduled'/);
});

// ── Agents page, flag on, live backend ───────────────────────────────────────────────

test('Agents with "Show unfinished" on has no project picker, no sample text and no second composer; one real task composer', async () => {
  const { handler } = agentsServer();
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, { unfinished: true });
    await d.waitFor(() => d.q('[data-agent-composer]'), { what: 'the task composer' });
    const text = d.text();
    for (const bad of ['HomeLab', 'Kitchen', 'Sample', 'Preview', 'Scheduled routines', 'Suggested connectors', 'New channel', 'Choose project']) {
      assert.ok(!text.includes(bad), `"${bad}" must not appear on #/agents`);
    }
    assert.equal(d.qa('[data-agent-composer]').length, 1, 'exactly one composer');
    assert.equal(d.qa('[aria-label="Choose project"]').length, 0);
  });
});

test('a task starts with no project: the request has a prompt, harness, effort and approval, and no project field', async () => {
  const { handler, posts } = agentsServer();
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountAgents(d, { unfinished: true });
    const box = await d.waitFor(() => d.q('textarea#agent-home-draft'), { what: 'the task box' });
    await d.setValue(box, 'Tidy the downloads folder');
    await d.click(d.q('[data-draft-send]'));
    await d.waitFor(() => posts.length > 0, { what: 'the task request' });
    assert.equal(posts.length, 1);
    assert.deepEqual(posts[0].body, { kind: 'task', prompt: 'Tidy the downloads folder', harness: 'auto', effort: 'medium', approval: 'ask', clientSentAt: posts[0].body.clientSentAt, clientTimeZone: posts[0].body.clientTimeZone });
    assert.ok(!('projectId' in posts[0].body) && !('project' in posts[0].body), 'no project is sent or needed');
    await d.waitFor(() => d.q('[data-draft-open-task]'), { what: 'the started notice' });
  });
});

test('approval: with full auto off it is a plain "Ask first" label (nothing to choose, nothing sent but ask); with full auto on the pick is what is sent', async () => {
  // Off: no control, no Read-only anywhere.
  {
    const { handler, posts } = agentsServer({ settings: { ...AGENT_SETTINGS, fullAuto: false } });
    await withDom(server, { hash: '#/agents', handler }, async (d) => {
      await mountAgents(d);
      const plus = await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu button' });
      await d.click(plus);
      await d.waitFor(() => d.q('[data-draft-approval]'), { what: 'the approval label' });
      assert.equal(d.q('[data-draft-approval]').tagName, 'SPAN', 'a label, not a button');
      assert.ok(!/Read only/i.test(d.text()), 'Read-only was never sent and the server has no such mode');
      await d.click(plus);
      await d.setValue(d.q('textarea#agent-home-draft'), 'Summarise my week');
      await d.click(d.q('[data-draft-send]'));
      await d.waitFor(() => posts.length === 1, { what: 'the request' });
      assert.equal(posts[0].body.approval, 'ask');
    });
  }
  // On: the chosen mode is sent.
  {
    const { handler, posts } = agentsServer({ settings: { ...AGENT_SETTINGS, fullAuto: true } });
    await withDom(server, { hash: '#/agents', handler }, async (d) => {
      await mountAgents(d);
      const plus = await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'composer + menu button' });
      await d.click(plus);
      await d.waitFor(() => d.q('[data-draft-approval-choice="auto"]'), { what: 'the approval choices' });
      await d.click(d.q('[data-draft-approval-choice="auto"]'));
      await d.click(plus);
      await d.setValue(d.q('textarea#agent-home-draft'), 'Summarise my week');
      await d.click(d.q('[data-draft-send]'));
      await d.waitFor(() => posts.length === 1, { what: 'the request' });
      assert.equal(posts[0].body.approval, 'auto');
    });
  }
});

// ── Remote browser ───────────────────────────────────────────────────────────────────

/** What `useRemoteBrowserEnabled` answers (and whether it asked the server at all) for an account where Agents is `available`. */
async function remoteBrowserProbe(browser, available = true) {
  const { handler } = agentsServer({ browser });
  let answer;
  let asked;
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { useRemoteBrowserEnabled } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    function Pinned() { const v = useRemoteBrowserEnabled(available); answer = v; return null; }
    await d.mount(h(AgentsAvailabilityOverride, { value: { available, settled: true } }, h(Pinned)));
    await d.settle(250);
    asked = d.requests.some((r) => r.url === '/api/agents/browser/sessions');
  });
  return { answer, asked };
}

test('Remote browser is off while the server says enabled:false, on when it says enabled:true, and never asked about where Agents is not available', async () => {
  assert.deepEqual(await remoteBrowserProbe({ enabled: false, sessions: [] }), { answer: false, asked: true });
  assert.deepEqual(await remoteBrowserProbe({ enabled: true, sessions: [] }), { answer: true, asked: true });
  assert.deepEqual(await remoteBrowserProbe({ enabled: true, sessions: [] }, false), { answer: false, asked: false }, 'no 404 on every visit for an account without Agents (L38 PR 5)');
});

// ── The 404s: GET /api/agents/runs and GET /api/agents/settings ──────────────────────────────

test('the rail does not request /api/agents/runs or /api/agents/settings until the agents probe says they exist for this account', async () => {
  const run = async (available) => {
    let seen = [];
    await withDom(server, { hash: '#/agents', handler: (rel) => (rel.startsWith('/api/agents/runs') ? { runs: [] } : rel.startsWith('/api/agents/settings') ? AGENT_SETTINGS : {}) }, async (d) => {
      const { useRecentRuns } = await d.ssr('/src/v2/shell/agent-recent.ts');
      const { useAgentStop } = await d.ssr('/src/v2/shell/AgentStop.tsx');
      const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
      const h = d.React.createElement;
      function Probe() { useRecentRuns(); useAgentStop(); return null; }
      await d.mount(h(AgentsAvailabilityOverride, { value: { available, settled: true } }, h(Probe)));
      await d.settle(120);
      seen = d.requests.filter((r) => r.url.startsWith('/api/agents/runs') || r.url.startsWith('/api/agents/settings')).map((r) => r.url);
    });
    return seen;
  };
  assert.deepEqual(await run(false), [], 'no request that can only be a 404');
  const on = await run(true);
  assert.ok(on.some((u) => u.startsWith('/api/agents/runs')) && on.some((u) => u.startsWith('/api/agents/settings')), 'with agents available they are read');
});
