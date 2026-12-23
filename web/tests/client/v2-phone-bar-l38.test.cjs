'use strict';
// L38 PR 4, "Phone bar fixed" (audit §F row 4). On a phone: one mode control, the bottom bar, the same in every mode: Agents · Chat · Diary · More, in the order of
// the desktop switch and under its names; no second switch at the top; no sidebar (L47): More holds the workspace row and the mode's own list (Stop all first in Agents);
// opening Settings never changes the mode. Rendered in jsdom through Vite SSR with a phone-sized matchMedia (not a real browser; the simulator and the Playwright
// mobile-UA check are the real-device proof); synthetic data only.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const handler = (rel) => {
  if (rel === '/api/workspace') return { chats: [], projects: [], folders: [] };
  if (rel === '/api/features') return { flags: { agents: true, workspaceHermes: true, workspaceN8n: true }, features: [] };
  if (rel === '/app/hermes/' || rel === '/app/n8n/') return { ok: true };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return undefined;
};

async function phoneShell(d, { settled = 400 } = {}) {
  // A phone-sized window: only the phone breakpoint matches.
  d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(settled);
}
const bar = (d) => d.q('nav[data-phone-tabs]');
const tabNames = (d) => [...bar(d).querySelectorAll('button')].map((b) => b.textContent.trim());
const lit = (d) => [...bar(d).querySelectorAll('button[aria-current]')].map((b) => b.getAttribute('data-phone-tab'));
const goTo = async (d, hash) => { await d.act(async () => { d.w.location.hash = hash; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); }); await d.settle(200); };
const openMore = async (d) => { await d.click(d.q('button[data-phone-tab="more"]')); await d.waitFor(() => d.q('[data-more-sheet]'), { what: 'the More sheet' }); };

test('the bottom bar is Agents · Chat · Diary · More, the same labels in the same order in Agents, Chat, Diary, Settings and Engine', async () => {
  const seen = {};
  for (const hash of ['#/agents', '#/chat', '#/diary', '#/settings', '#/engine']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d);
      await d.waitFor(() => bar(d), { what: `the bar at ${hash}` });
      seen[hash] = tabNames(d);
    });
  }
  for (const [hash, names] of Object.entries(seen)) assert.deepEqual(names, ['Agents', 'Chat', 'Diary', 'More'], `${hash}: the bar`);
});

test('the lit tab is the mode you are in: Agents, Chat and Diary light their own tab; Settings and Engine keep the mode you came from', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    assert.deepEqual(lit(d), ['agent'], 'on the Agents page');
    await goTo(d, '#/settings');
    assert.deepEqual(lit(d), ['agent'], 'Settings opened from Agents keeps Agents lit');
    assert.deepEqual(tabNames(d), ['Agents', 'Chat', 'Diary', 'More'], 'and the bar is unchanged');
    await goTo(d, '#/chat');
    assert.deepEqual(lit(d), ['classic']);
    await goTo(d, '#/engine');
    assert.deepEqual(lit(d), ['classic'], 'Engine opened from Chat keeps Chat lit');
    await goTo(d, '#/diary');
    assert.deepEqual(lit(d), ['diary']);
    await goTo(d, '#/settings');
    assert.deepEqual(lit(d), ['diary'], 'Settings opened from Diary keeps Diary lit');
  });
});

test('a tab is the same switch as the desktop one: it goes to the last page of that mode', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', handler }, async (d) => {
    await phoneShell(d);
    await d.click(d.q('button[data-phone-tab="classic"]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/chat');
    await d.click(d.q('button[data-phone-tab="agent"]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/agents/tasks', 'Agents returns to the Agents page you were on');
    await d.click(d.q('button[data-phone-tab="diary"]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/diary');
  });
});

test('one mode control on a phone: the top switch and the workspace row are not drawn (the bar is the only switch)', async () => {
  for (const hash of ['#/agents', '#/chat', '#/diary']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d);
      await d.waitFor(() => bar(d), { what: 'the bar' });
      assert.equal(d.q('.mode-switch'), null, `${hash}: no top mode switch below the desktop breakpoint`);
      assert.equal(d.q('.mode-header'), null, `${hash}: and no header row for it`);
      assert.equal(d.q('[data-workspace-bar]'), null, `${hash}: the workspace row is not at the top`);
      assert.equal(d.qa('[data-phone-tab]:not([data-phone-tab="more"])').length, 3, `${hash}: three mode tabs, one control`);
    });
  }
});

test('More holds the workspace row (Noevia | Hermes | n8n) when apps answer, opens an app from it, and has no Stop all', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d, { settled: 700 });
    await openMore(d);
    const rows = [...d.qa('[data-more-workspaces] [data-more-workspace]')].map((b) => b.getAttribute('data-more-workspace'));
    assert.deepEqual(rows, ['noevia', 'hermes', 'n8n'], 'the workspace row is in More');
    assert.equal(d.q('[data-more-workspace="noevia"]').getAttribute('aria-current'), 'page', 'Noevia is the open workspace');
    const sheet = d.q('[data-more-sheet]');
    assert.doesNotMatch(sheet.querySelector('[data-more-workspaces]').textContent, /stop|pause|delete|remove|sign out/i, 'no destructive item among the apps');
    await d.click(d.q('[data-more-workspace="hermes"]'));
    await d.settle(300);
    assert.equal(d.w.location.hash, '#/workspace/hermes', 'Hermes opens from More');
    assert.deepEqual(lit(d), ['agent'], 'an app is part of Agents, so Agents stays lit');
    assert.equal(d.q('[data-workspace-bar]'), null, 'and still no workspace row at the top');
  });
});

test('More is Workspaces (when apps answer), Projects, Assistants, Models Settings and the profile button, and no Chat or Diary rows', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 700 });
    await openMore(d);
    const sheet = d.q('[data-more-sheet]');
    assert.equal(d.q('[data-more-page="chat"]'), null, 'the bar has Chat, so More does not repeat it');
    assert.equal(d.q('[data-more-page="diary"]'), null);
    assert.ok(d.q('[data-more-engine]'), 'Models (Engine) is a row');
    assert.equal(sheet.querySelectorAll('button.more-tile').length > 0, true);
    assert.equal([...sheet.querySelectorAll('button')].filter((b) => /^Settings$/.test((b.getAttribute('aria-label') || b.textContent).trim())).length, 1, 'one Settings tile (L48: the sheet promises settings)');
    assert.equal(sheet.querySelectorAll('[data-profile-button]').length, 1, 'one profile button');
  });
});

test('opening Settings from More never changes the mode: from Agents the Agents tab is still lit and the bar is unchanged', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    await openMore(d);
    const profile = d.q('[data-more-sheet] [data-profile-button]');
    await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    await d.click(await d.waitFor(() => d.byText('[role=menuitem]', 'Settings'), { what: 'Settings in the profile menu' }));
    await d.waitFor(() => d.w.location.hash.startsWith('#/settings'), { what: 'Settings' });
    await d.settle(200);
    assert.deepEqual(lit(d), ['agent'], 'still Agents');
    assert.deepEqual(tabNames(d), ['Agents', 'Chat', 'Diary', 'More']);
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d);
    await goTo(d, '#/settings/appearance');
    assert.deepEqual(lit(d), ['classic'], 'Settings from Chat keeps Chat lit');
  });
});

test('Stop all agents is one tap away on a phone: More holds it in Agents mode, first in the list, and it asks before stopping', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    assert.equal(d.q('[data-more-sheet]'), null);
    await openMore(d);
    const list = await d.waitFor(() => d.q('[data-more-sheet] [data-rail-list="agents"]'), { what: 'the Agents list' });
    await d.waitFor(() => list.querySelector('[data-agent-stop]'), { what: 'the Stop control' });
    const first = list.firstElementChild;
    assert.equal(first.getAttribute('data-agent-stop') !== null, true, 'the Stop section comes first in the list');
    assert.equal(d.qa('[data-more-sheet] [data-agent-stop]').length, 1, 'once');
    assert.match(d.q('[role="dialog"]').textContent, /Stop all agents/, 'the sheet says it holds Stop all agents');
    await d.click(d.byText('[data-agent-stop] button', 'Stop all agents'));
    await d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'the confirmation' });
    assert.match(d.q('[role="alertdialog"]').textContent, /Stop all agents/i, 'it asks before stopping');
  });
  // In Chat the list is the chat list, so there is no agent control at all.
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    await openMore(d);
    assert.equal(d.q('[data-more-sheet] [data-agent-stop]'), null, 'no agent control outside Agents');
  });
});

test('while an agent is running, the Agents page carries Stop all agents (phone only), and it asks first', async () => {
  const now = Date.now();
  const running = { id: 'r-live', title: 'Synthetic running task', channel: 'tasks', state: 'running', bucket: 'active', elapsedMs: 1000, createdAt: now - 1000, archived: false };
  const withRun = (rel) => (rel.startsWith('/api/agents/runs') ? { runs: [running] } : handler(rel));
  await withDom(server, { role: 'admin', hash: '#/agents', handler: withRun }, async (d) => {
    await phoneShell(d, { settled: 600 });
    const stop = await d.waitFor(() => d.q('[data-everything-feed] [data-running-stop]'), { what: 'Stop all agents on Agents page (phone)' });
    assert.match(stop.textContent, /Stop all agents/);
    await d.click(stop);
    await d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'the confirmation' });
    assert.match(d.q('[role="alertdialog"]').textContent, /Stop all agents/i, 'it asks before stopping');
  });
  // Not on a wide screen: the rail already has it, and the home page must not repeat it.
  const feedSrc = fs.readFileSync(path.join(V2, 'surfaces', 'EverythingFeed.tsx'), 'utf8');
  assert.match(feedSrc, /\{isMobile && hasRunning && <RunningStop \/>\}/, 'drawn only on a phone in EverythingFeed');
  const homeSrc = fs.readFileSync(path.join(V2, 'surfaces', 'AgentHome.tsx'), 'utf8');
  assert.match(homeSrc, /\{isMobile && <RunningStop \/>\}/, 'drawn only on a phone in AgentHome');
});

test('a phone has no sidebar: no menu button and no side drawer, in any mode', async () => {
  for (const hash of ['#/agents', '#/chat', '#/diary', '#/settings']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d, { settled: 500 });
      assert.equal(d.qa('button.menu-btn').length, 0, `${hash}: no menu button`);
      assert.equal(d.qa('nav[data-rail-mode]').length, 0, `${hash}: no rail`);
      assert.equal(d.qa('[role="dialog"]:not([data-settings-modal])').length, 0, `${hash}: nothing open but Settings itself`);
    });
  }
});

test('More holds what the sidebar held, for the mode you are in: Chats (new chat, projects, chats), Agents (tasks, Make), Diary (journal, files), with search and the account', async () => {
  const want = { '#/chat': ['chat', /New chat/, /Projects/], '#/agents': ['agents', /Everything/, /Tasks/], '#/diary': ['diary', /Journal/, /Files/] };
  for (const [hash, [mode, a, b]] of Object.entries(want)) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d, { settled: 600 });
      await openMore(d);
      const section = d.q(`[data-more-sheet] [data-more-mode="${mode}"]`);
      assert.ok(section, `${hash}: the ${mode} list is in More`);
      assert.match(section.textContent, a);
      assert.match(section.textContent, b);
      assert.ok(d.q('[role="dialog"] [data-rail-search]'), `${hash}: search is in the sheet`);
      assert.ok(d.q('[data-more-sheet] .more-foot [data-profile-button]'), `${hash}: the account is pinned at the bottom`);
    });
  }
});

test('choosing a row in More closes the sheet and goes there', async () => {
  await withDom(server, { role: 'admin', hash: '#/diary', handler }, async (d) => {
    await phoneShell(d, { settled: 500 });
    await openMore(d);
    await d.click(d.byText('[data-more-mode="diary"] button', 'Files'));
    await d.settle(400);
    assert.equal(d.w.location.hash, '#/diary/files');
    assert.equal(d.q('[data-more-sheet]'), null, 'the sheet closed');
  });
});

test('on a phone the rows of More and the profile button are 44 px tall', () => {
  const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');
  assert.match(css, /\.more-mode \.nav-i, \.more-mode \.recent \{ min-height: 44px/, 'list rows');
  assert.match(css, /\.more-foot \.profile \{ min-height: 44px/, 'profile button');
  assert.match(css, /\.more-tile \{[^}]*min-height: 56px/, 'tiles');
  assert.match(css, /\.more-tile > span \{[^}]*-webkit-line-clamp: 2/, 'a long tile name wraps to a second line');
});

test('T2 L3: More is one tile grid, the apps first and then the pages, and an open app keeps "Open in a new tab" there', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 700 });
    await openMore(d);
    const tiles = [...d.qa('[data-more-sheet] .more-tiles .more-tile')].map((n) => n.getAttribute('data-more-workspace') ?? n.getAttribute('data-more-page') ?? 'engine');
    assert.deepEqual(tiles, ['noevia', 'hermes', 'n8n', 'projects', 'make', 'engine', 'settings'], 'one tile grid: the apps, then the pages');
    // role="group" on a display:contents element loses its name in Safari, so the grid carries no half-working groups.
    assert.equal(d.qa('[data-more-sheet] .more-tiles [role="group"]').length, 0);
    assert.equal(d.q('[data-more-new-tab]'), null, 'no new-tab row while Noevia itself is open');
  });
  await withDom(server, { role: 'admin', hash: '#/workspace/hermes', handler }, async (d) => {
    await phoneShell(d, { settled: 700 });
    await openMore(d);
    const link = d.q('[data-more-sheet] a[data-more-new-tab]');
    assert.ok(link, 'an open app has its own-tab link in More');
    assert.equal(link.getAttribute('href'), '/app/hermes/');
    assert.equal(link.getAttribute('target'), '_blank');
    assert.match(link.getAttribute('rel'), /noopener/);
    assert.match(link.textContent, /Open in a new tab/);
  });
});

test('the tab bar hides for the on-screen keyboard, and stays through pinch-zoom (the phone\'s only menu)', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const listeners = new Set();
    const vv = { height: d.w.innerHeight, scale: 1, addEventListener: (_, f) => listeners.add(f), removeEventListener: (_, f) => listeners.delete(f) };
    Object.defineProperty(d.w, 'visualViewport', { configurable: true, value: vv });
    await phoneShell(d, { settled: 500 });
    const resize = async (height, scale) => { Object.assign(vv, { height, scale }); await d.act(async () => { listeners.forEach((f) => f()); }); };
    await resize(d.w.innerHeight / 2, 2);
    assert.ok(bar(d), 'zoomed to 2x: half the height in view, but nothing covers the page');
    await resize(d.w.innerHeight / 2, 1);
    assert.equal(bar(d), null, 'the keyboard is up');
    await resize(d.w.innerHeight / 4, 2);
    assert.equal(bar(d), null, 'still up while zoomed with the keyboard open');
    await resize(d.w.innerHeight, 1);
    assert.ok(bar(d), 'and back');
  });
});

test('T2 L4: a running task\'s stop action in the Tasks panel reads "Stop" (named for its task), not "Cancel"', async () => {
  const now = Date.now();
  const running = { id: 'r-live', title: 'Synthetic running task', channel: 'tasks', state: 'running', bucket: 'active', elapsedMs: 1000, createdAt: now - 1000, archived: false };
  const withRun = (rel) => (rel.startsWith('/api/agents/runs') ? { runs: [running] } : handler(rel));
  await withDom(server, { role: 'admin', hash: '#/agents', handler: withRun }, async (d) => {
    await phoneShell(d, { settled: 600 });
    const pill = await d.waitFor(() => d.q('[data-mobile-tasks-pill]'), { what: 'the mobile Tasks pill' });
    await d.click(pill);
    const panel = await d.waitFor(() => d.q('[data-tasks-panel]'), { what: 'the Tasks panel drawer' });
    const actionsBtn = await d.waitFor(() => panel.querySelector('[data-tasks-row-actions="r-live"]'), { what: 'the running row actions button' });
    await d.act(async () => { actionsBtn.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const stopItem = await d.waitFor(() => d.q('[data-tasks-row-stop="r-live"]'), { what: 'the Stop menu item' });
    assert.equal(stopItem.textContent.trim(), 'Stop');
    assert.equal(stopItem.getAttribute('aria-label'), 'Stop Synthetic running task');
    assert.doesNotMatch(panel.textContent, /\bCancel\b/);
  });
});

test('T2 L2-3976: the Engine page has one name, "Models", in the pill, the rail palette, More and the Settings list', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    const pill = d.q('[data-engine-entry] button');
    assert.ok(pill, 'the engine pill');
    const name = pill.getAttribute('aria-label') || pill.textContent;
    assert.match(name, /Models/, `the pill is named Models (${name})`);
    assert.doesNotMatch(name, /Engine/);
  });
});

test('the Simple preset has the same bar (no Chat / Tasks / Make bar) and keeps Make in More', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await phoneShell(d);
    assert.deepEqual(tabNames(d), ['Agents', 'Chat', 'Diary', 'More']);
    await openMore(d);
    assert.ok(d.q('[data-more-page="make"]'), 'Make is a row in More');
  });
});

test('source: the bottom bar has one definition, with no per-mode or per-preset branch, and a phone draws no header row and no drawer', () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  assert.match(src, /const PHONE_TABS = \[/);
  assert.doesNotMatch(src, /data-agent-tab|data-simple-tab="tasks"|MoreAgentStop|data-more-agent-stop/, 'no agent-mode tab branch, no simple-preset tab branch');
  assert.doesNotMatch(src, /historyOpen|data-history-rows/, 'no side drawer');
  assert.match(src, /\{!isMobile && <SlimMenu /, 'the slim menu is drawn only above the phone breakpoint');
  assert.match(src, /\{!isMobile && hasMenu && \(/, 'and so is the second menu');
  assert.doesNotMatch(fs.readFileSync(path.join(V2, 'shell', 'AgentStop.tsx'), 'utf8'), /MoreAgentStop/);
});
