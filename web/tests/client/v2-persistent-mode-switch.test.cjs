'use strict';
// #3872: Persistent top-level mode switch on every route and viewport. L38 PR 2: it is Agents | Chat | Diary, each segment returns to the last page of ITS
// mode (Engine, Settings and Assistants are never a return target), it shows the current mode on pages that belong to no mode, and Agents is offered
// only where the server says it is on for the account (otherwise a link to it opens one plain panel).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: true, engineView: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel.startsWith('/api/agents/feed')) return { items: [] };
  if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  if (rel.startsWith('/api/projects')) return { projects: [] };
  if (rel.startsWith('/api/health')) return { inferenceUp: true, diaryUp: false };
  if (rel.startsWith('/api/model-library')) return { models: [] };
  if (rel.startsWith('/api/models')) return { data: [] };
  return {};
};

async function mountShell(d, role = 'admin') {
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!globalThis.ResizeObserver) { globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role, displayName: 'QA User' }, authenticated: true };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(AgentsAvailabilityProvider, null,
              h(AppShell, null))))))
  );
  await d.settle();
}

for (const route of ['#/agents', '#/agents/tasks', '#/chat']) {
  test(`#3872: persistent Chat/Agents switch renders on ${route}`, async () => {
    await withDom(server, { hash: route, handler }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => d.q('[data-mode="agent"]') && d.q('[data-mode="classic"]'), { what: `mode switch on ${route}` });
      const agentBtn = d.q('[data-mode="agent"]');
      const chatBtn = d.q('[data-mode="classic"]');
      assert.ok(agentBtn, `agent switch present on ${route}`);
      assert.ok(chatBtn, `chat switch present on ${route}`);
      const expectAgent = route.startsWith('#/agents');
      assert.equal(agentBtn.getAttribute('aria-pressed'), String(expectAgent));
      assert.equal(chatBtn.getAttribute('aria-pressed'), String(!expectAgent));
    });
  });
}

test('#3872: clicking classic then agent switches route and pressed state', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-mode="classic"]'), { what: 'classic button' });
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/chat', 'clicking Chat switches from #/agents to #/chat');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-pressed'), 'true');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-pressed'), 'false');

    await d.click(d.q('[data-mode="agent"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/agents', 'clicking Agents switches back to #/agents');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-pressed'), 'true');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-pressed'), 'false');
  });
});

const modes = (d) => d.qa('.mode-switch [data-mode]').map((b) => b.getAttribute('data-mode'));
const pressed = (d) => d.qa('.mode-switch [data-mode][aria-pressed="true"]').map((b) => b.getAttribute('data-mode'));
const go = async (d, hash) => { d.w.location.hash = hash; await d.settle(150); };

test('L38-006/010: the one switch is Agents | Chat | Diary, in that order', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => modes(d).length === 3, { what: 'three segments' });
    assert.deepEqual(modes(d), ['agent', 'classic', 'diary']);
    assert.deepEqual(d.qa('.mode-switch button').map((b) => b.textContent.trim()), ['Agents', 'Chat', 'Diary']);
    assert.equal(d.qa('.mode-switch').length, 1, 'one switch, not two');
    assert.equal(d.q('[role="tablist"][aria-label="Chat or Agent"]'), null, 'no second Chat | Agent segment in the chat');
  });
});

test('L38-004: Chat -> Models -> Agents -> Chat ends on a chat page, not on Models', async () => {
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-mode="agent"]') && d.q('[data-mode="classic"]'), { what: 'the switch' });
    await go(d, '#/engine');
    await d.click(d.q('[data-mode="agent"]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/agents');
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/chat/c1', 'Chat goes back to the chat you were in');
    assert.deepEqual(pressed(d), ['classic']);
  });
});

test('L38-004: from Diary, Chat leaves Diary; and Diary comes back to the Diary page you left', async () => {
  await withDom(server, { hash: '#/diary', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => modes(d).length === 3, { what: 'the switch' });
    assert.deepEqual(pressed(d), ['diary']);
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/chat', 'Chat is not Diary');
    assert.deepEqual(pressed(d), ['classic']);
    await go(d, '#/projects');
    await d.click(d.q('[data-mode="diary"]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/diary');
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/projects', 'a project page counts as a Chat page');
  });
});

test('L38-048: Engine and Settings keep the mode you came from and show it', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => modes(d).length === 3, { what: 'the switch' });
    await go(d, '#/engine');
    assert.deepEqual(pressed(d), ['classic'], 'Models opened from Chat is in Chat');
    await go(d, '#/settings/layout');
    assert.deepEqual(pressed(d), ['classic'], 'Settings opened from Chat is in Chat');
    await go(d, '#/agents');
    await go(d, '#/engine');
    assert.deepEqual(pressed(d), ['agent'], 'Machines opened from Agents is in Agents');
    await go(d, '#/settings/layout');
    assert.deepEqual(pressed(d), ['agent']);
    await go(d, '#/diary');
    await go(d, '#/engine');
    assert.deepEqual(pressed(d), ['diary']);
  });
});

test('L38-048: every mode has one place; pages that belong to no mode have none', async () => {
  const { modeOfRoute } = await server.ssrLoadModule('/src/v2/shell/mode-intent.ts');
  assert.equal(modeOfRoute('agents', null), 'agent');
  assert.equal(modeOfRoute('chat', null), 'classic');
  assert.equal(modeOfRoute('projects', null), 'classic');
  assert.equal(modeOfRoute('diary', null), 'diary');
  assert.equal(modeOfRoute('chat', 'hermes'), 'agent', 'an embedded app is Agent');
  for (const s of ['engine', 'assistants', 'settings', 'ai', 'make', 'spaces']) assert.equal(modeOfRoute(s, null), null, `${s} belongs to no mode`);
});

test('the switch is centred and the same size whatever the width (CSS rules)', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const css = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'shell', 'mode-switch.css'), 'utf8');
  assert.match(css, /grid-template-columns: minmax\(0, 1fr\) auto minmax\(0, 1fr\);/, 'equal outer columns put the switch in the middle');
  assert.doesNotMatch(css, /grid-template-columns: 1fr 10rem auto/, 'the narrow rule no longer pushes the switch sideways');
  assert.match(css, /width: calc\(var\(--mode-count\) \* 5\.5rem\);/, 'a fixed width per segment');
});

// ── L38-063: Agents only where the server says it is on for the account ─────────────────────

const offHandler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: false }, features: [] };
  if (rel.startsWith('/api/chats')) return { chats: [], projects: [] };
  if (rel.startsWith('/api/projects')) return { projects: [] };
  return {};
};

test('L38-063: Agents is off for the account: no Agents segment, and a link opens one plain panel with no /api/agents call', async () => {
  await withDom(server, { hash: '#/agents', role: 'admin', handler: offHandler }, async (d) => {
    await mountShell(d, 'admin');
    const panel = await d.waitFor(() => d.q('[data-agents-off]'), { what: 'the not-switched-on panel' });
    assert.match(panel.textContent, /Agents isn't switched on for this account/);
    assert.equal(d.qa('[data-agents-off]').length, 1, 'ONE panel');
    assert.ok(d.q('[data-agents-off-admin]'), 'an administrator is pointed at Features');
    assert.ok(!modes(d).includes('agent') || pressed(d).includes('agent'), 'the switch does not offer Agents from elsewhere');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/agents/')).length, 0, 'nothing asks the server for agents data');
    await go(d, '#/chat');
    assert.deepEqual(modes(d), ['classic', 'diary'], 'from Chat there is no Agents segment');
    assert.equal(d.q('[data-agents-off]'), null);
  });
  await withDom(server, { hash: '#/agents', role: 'member', handler: offHandler }, async (d) => {
    await mountShell(d, 'member');
    const panel = await d.waitFor(() => d.q('[data-agents-off]'), { what: 'the panel for a member' });
    assert.match(panel.textContent, /Agents isn't switched on for this account/);
    assert.equal(d.q('[data-agents-off-admin]'), null, 'a member is not told about administrator settings');
  });
});

test('L38-063: Agents is on for the account: the page opens, the segment shows, and there is no panel', async () => {
  await withDom(server, { hash: '#/agents', role: 'admin', handler }, async (d) => {
    await mountShell(d, 'admin');
    await d.waitFor(() => modes(d).includes('agent'), { what: 'the Agents segment' });
    await d.settle(200);
    assert.equal(d.q('[data-agents-off]'), null);
    assert.ok(d.requests.some((r) => r.url.startsWith('/api/agents/summary')), 'the page reads the agents data');
  });
});
