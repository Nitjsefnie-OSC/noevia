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

async function mountShell(d, role = 'admin', pin = null) {
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!globalThis.ResizeObserver) { globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider, AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role, displayName: 'QA User' }, authenticated: true };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            pin ? h(AgentsAvailabilityOverride, { value: pin }, h(AppShell, null))
              : h(AgentsAvailabilityProvider, null,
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
      assert.equal(agentBtn.getAttribute('aria-current'), expectAgent ? 'page' : null);
      assert.equal(chatBtn.getAttribute('aria-current'), expectAgent ? null : 'page');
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
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-current'), 'page');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-current'), null);

    await d.click(d.q('[data-mode="agent"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/agents', 'clicking Agents switches back to #/agents');
    assert.equal(d.q('[data-mode="agent"]').getAttribute('aria-current'), 'page');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-current'), null);
  });
});

const modes = (d) => d.qa('.mode-switch [data-mode]').map((b) => b.getAttribute('data-mode'));
const pressed = (d) => d.qa('.mode-switch [data-mode][aria-current]').map((b) => b.getAttribute('data-mode'));
const go = async (d, hash) => { d.w.location.hash = hash; await d.settle(150); };

test('L38-006/010 + L43: the single top switch is Agents | Chat | Diary | Make, in that order, with no second mode row', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => modes(d).length === 4, { what: 'four segments' });
    assert.deepEqual(modes(d), ['agent', 'classic', 'diary', 'make']);
    assert.deepEqual(d.qa('.mode-switch button').map((b) => b.textContent.trim()), ['Agents', 'Chat', 'Diary', 'Make']);
    assert.equal(d.qa('.mode-switch').length, 1, 'one switch, not two');
    assert.equal(d.q('[data-simple-bar]'), null, 'no duplicate second mode bar');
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
    await d.waitFor(() => modes(d).length === 4, { what: 'the switch' });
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
    await d.waitFor(() => modes(d).length === 4, { what: 'the switch' });
    await go(d, '#/engine');
    assert.deepEqual(pressed(d), ['classic'], 'Models opened from Chat is in Chat');
    assert.equal(d.q('[data-mode="classic"]').getAttribute('aria-current'), 'true', 'Engine belongs to no mode: Chat is the mode you came from, not the current page');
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
  // Hermes + n8n on a phone: the workspace tabs stay on one row, and the two-row layout starts before three tabs and the switch stop fitting side by side.
  assert.match(css, /@container \(max-width: 47\.9rem\) \{\s*\.mode-header, \.mode-header\[data-workspace-bar\] \{ grid-template-columns: 1fr auto;/, 'one row from an upright tablet (48rem) up; only much larger text makes it two');
  assert.doesNotMatch(css, /@container \(max-width: 56rem\)/);
  assert.match(css, /\[dir="rtl"\] \.mode-switch \.mode-track::before \{ transform: translateX\(calc\(var\(--mode-index\) \* -1/, 'the chosen tone slides the other way right-to-left');
  assert.doesNotMatch(css, /max-width: 23rem/);
  assert.match(css, /\.mode-header nav:not\(\.mode-switch\) \{[^}]*flex-wrap: nowrap/, 'the workspace tabs never wrap onto a second and third row');
  assert.match(css, /\.mode-header \[data-workspace\], \.mode-header \[data-workspace-new-tab\] \{[^}]*flex-shrink: 0/, 'a workspace tab never shrinks below its label');
});

test('the switch is a nav with aria-current, not a group of toggle buttons; it holds its full width, empty, until the Agents check has answered', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => modes(d).length === 4, { what: 'the switch' });
    const sw = d.q('.mode-switch');
    assert.equal(sw.tagName, 'NAV');
    assert.ok(sw.getAttribute('aria-label'));
    assert.equal(d.qa('.mode-switch [aria-pressed]').length, 0, 'no toggle semantics');
    assert.equal(d.q('.mode-switch[role="group"]'), null);
  });
  // Before the check answers: one placeholder with all three slots reserved and no buttons, so nothing grows or slides afterwards.
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d, 'admin', { available: false, settled: false });
    const pending = await d.waitFor(() => d.q('.mode-switch[data-pending]'), { what: 'the placeholder' });
    assert.equal(pending.style.getPropertyValue('--mode-count'), '4');
    assert.equal(d.qa('.mode-switch button').length, 0);
    assert.equal(pending.getAttribute('aria-hidden'), 'true');
  });
  // Answered, Agents on: the real switch has the same three slots the placeholder held.
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await mountShell(d, 'admin', { available: true, settled: true });
    const real = await d.waitFor(() => d.q('.mode-switch[data-mode-count]'), { what: 'the real switch' });
    assert.equal(real.getAttribute('data-mode-count'), '4');
    assert.equal(d.q('.mode-switch[data-pending]'), null);
  });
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
    assert.doesNotMatch(panel.textContent, /Ask an administrator/, 'an administrator is not told to ask one');
    assert.ok(!modes(d).includes('agent') || pressed(d).includes('agent'), 'the switch does not offer Agents from elsewhere');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/agents/')).length, 0, 'nothing asks the server for agents data');
    await go(d, '#/chat');
    assert.deepEqual(modes(d), ['classic', 'diary', 'make'], 'from Chat there is no Agents segment');
    assert.equal(d.q('[data-agents-off]'), null);
  });
  await withDom(server, { hash: '#/agents', role: 'member', handler: offHandler }, async (d) => {
    await mountShell(d, 'member');
    const panel = await d.waitFor(() => d.q('[data-agents-off]'), { what: 'the panel for a member' });
    assert.match(panel.textContent, /Agents isn't switched on for this account/);
    assert.equal(d.q('[data-agents-off-admin]'), null, 'a member is not told about administrator settings');
    assert.match(panel.textContent, /Ask an administrator/);
    // The mode never stays Agents for an account that cannot open it: on Engine the switch shows Chat, and offers no Agents segment.
    await go(d, '#/engine');
    assert.deepEqual(modes(d), ['classic', 'diary', 'make']);
    assert.deepEqual(pressed(d), ['classic']);
    await go(d, '#/settings/layout');
    assert.deepEqual(pressed(d), ['classic']);
  });
});

test('a server error from the Agents check is not "Agents isn\'t switched on": it says it could not reach Agents and offers Retry, which asks again', async () => {
  let down = true;
  const flaky = (rel, method, body) => {
    if (rel.startsWith('/api/agents/summary') && down) return new Response('boom', { status: 500 });
    return handler(rel, method, body);
  };
  await withDom(server, { hash: '#/agents', role: 'admin', handler: flaky }, async (d) => {
    await mountShell(d, 'admin');
    const panel = await d.waitFor(() => d.q('[data-agents-unreachable]'), { what: 'the could-not-reach panel' });
    assert.equal(d.q('[data-agents-off]'), null, 'not the off panel');
    assert.match(panel.textContent, /Couldn't reach Agents/);
    const retry = panel.querySelector('button');
    assert.match(retry.textContent, /Try again/);
    const before = d.requests.filter((r) => r.url.startsWith('/api/agents/summary')).length;
    down = false;
    await d.click(retry);
    await d.settle(250);
    assert.ok(d.requests.filter((r) => r.url.startsWith('/api/agents/summary')).length > before, 'Retry asks again');
    assert.equal(d.q('[data-agents-unreachable]'), null);
    assert.equal(d.q('[data-agents-off]'), null);
    assert.ok(modes(d).includes('agent'));
  });
});

test('a Retry that fails again says so, with the time, and the button shows it is trying', async () => {
  const down = (rel, method, body) => {
    if (rel.startsWith('/api/agents/summary')) return new Response('boom', { status: 500 });
    return handler(rel, method, body);
  };
  await withDom(server, { hash: '#/agents', role: 'admin', handler: down }, async (d) => {
    await mountShell(d, 'admin');
    const panel = await d.waitFor(() => d.q('[data-agents-unreachable]'), { what: 'the could-not-reach panel' });
    assert.match(panel.textContent, /Couldn't reach Agents/);
    assert.doesNotMatch(panel.textContent, /Still can't/);
    await d.click(panel.querySelector('button'));
    await d.waitFor(() => /Still can't reach Agents\. Last tried at \d/.test(d.q('[data-agents-unreachable-text]')?.textContent ?? ''), { what: 'fresh feedback after a second failure' });
    assert.equal(d.q('[data-agents-unreachable] button').disabled, false, 'the button is usable again once the answer is in');
    assert.match(d.q('[data-agents-unreachable] button').textContent, /Try again/);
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
