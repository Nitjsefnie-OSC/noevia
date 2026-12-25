'use strict';
// L38 PR 4, "Phone bar fixed" (audit §F row 4). On a phone: one mode control, the bottom bar, the same in every mode: Agents · Chat · Diary · Settings, in the order of
// the computer's slim menu and under its names; no second switch at the top; each tab but Settings has its own menu under the page (v2-phone-menus.test.cjs);
// opening Settings never changes the mode you go back to. Rendered in jsdom through Vite SSR with a phone-sized matchMedia (not a real browser; the simulator and the Playwright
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
const openMenu = async (d) => { await d.click(d.q('main [data-menu-button]')); await d.waitFor(() => d.q('[role="dialog"][data-phone-menu] [data-rail-list]'), { what: 'the menu' }); };

test('the bottom bar is Agents · Chat · Diary · Settings, the same labels in the same order in Agents, Chat, Diary, Settings and Engine', async () => {
  const seen = {};
  for (const hash of ['#/agents', '#/chat', '#/diary', '#/settings', '#/engine']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d);
      await d.waitFor(() => bar(d), { what: `the bar at ${hash}` });
      seen[hash] = tabNames(d);
    });
  }
  for (const [hash, names] of Object.entries(seen)) assert.deepEqual(names, ['Agents', 'Chat', 'Diary', 'Settings'], `${hash}: the bar`);
});

test('the lit tab is the mode you are in: Agents, Chat, Diary and Settings light their own tab; Engine keeps the one you came from', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    assert.deepEqual(lit(d), ['agent'], 'on the Agents page');
    await goTo(d, '#/settings');
    assert.deepEqual(lit(d), ['settings'], 'Settings lights its own tab, and only that');
    assert.deepEqual(tabNames(d), ['Agents', 'Chat', 'Diary', 'Settings'], 'and the bar is unchanged');
    await goTo(d, '#/chat');
    assert.deepEqual(lit(d), ['classic']);
    await goTo(d, '#/engine');
    assert.deepEqual(lit(d), ['classic'], 'Engine opened from Chat keeps Chat lit');
    await goTo(d, '#/diary');
    assert.deepEqual(lit(d), ['diary']);
    await goTo(d, '#/settings');
    assert.deepEqual(lit(d), ['settings']);
    await goTo(d, '#/engine');
    assert.deepEqual(lit(d), ['diary'], 'a page of no tab after Settings: still the one you came from');
    await goTo(d, '#/make');
    assert.deepEqual(lit(d), ['agent'], 'Make is in the Agents menu');
    await goTo(d, '#/assistants');
    assert.notDeepEqual(lit(d), ['agent'], 'and Assistants in the Chat menu');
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
      assert.equal(d.qa('[data-phone-tab]').length, 4, `${hash}: four tabs, one control`);
    });
  }
});

test('leaving Settings goes back to the tab and the page you were on', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', handler }, async (d) => {
    await phoneShell(d);
    await d.click(d.q('button[data-phone-tab="settings"]'));
    await d.waitFor(() => d.q('[data-settings-page]'), { what: 'Settings' });
    assert.equal(d.w.location.hash, '#/settings');
    assert.equal(d.q('[data-settings-modal]'), null, 'a page, not a sheet over the bar');
    assert.ok(d.q('[data-route-surface="agents"]').hidden, 'the page before it is kept, out of sight');
    await d.click(d.q('button[data-phone-tab="agent"]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/agents/tasks');
    assert.equal(d.q('[data-route-surface="agents"]').hidden, false);
  });
});

test('Stop all agents is one tap away on a phone: the foot of the Agents menu, outside its scrolling list, and it asks before stopping', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    await openMenu(d);
    const stop = await d.waitFor(() => d.q('[data-phone-menu] [data-agent-stop]'), { what: 'the Stop control' });
    assert.equal(d.qa('[data-phone-menu] [data-agent-stop]').length, 1, 'once');
    assert.equal(stop.closest('.phone-menu-scroll'), null, 'not in the part that scrolls');
    await d.click(d.byText('[data-agent-stop] button', 'Stop all agents'));
    await d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'the confirmation' });
    assert.match(d.q('[role="alertdialog"]').textContent, /Stop all agents/i, 'it asks before stopping');
  });
  // In Chat the list is the chat list, so there is no agent control at all.
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    await openMenu(d);
    assert.equal(d.q('[data-phone-menu] [data-agent-stop]'), null, 'no agent control outside Agents');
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

test('at rest nothing is open: no rail, no dialog, and Settings has no menu button', async () => {
  for (const hash of ['#/agents', '#/chat', '#/diary', '#/settings']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phoneShell(d, { settled: 500 });
      assert.equal(d.qa('nav[data-rail-mode]').length, 0, `${hash}: no rail`);
      assert.equal(d.qa('[role="dialog"]').length, 0, `${hash}: nothing open`);
      assert.equal(d.qa('[data-menu-button]').length, hash === '#/settings' ? 0 : 1, `${hash}: the menu button`);
    });
  }
});

test('choosing a row in the menu closes it and goes there', async () => {
  await withDom(server, { role: 'admin', hash: '#/diary', handler }, async (d) => {
    await phoneShell(d, { settled: 500 });
    await openMenu(d);
    await d.click(d.byText('[data-phone-menu="diary"] button', 'Files'));
    await d.settle(400);
    assert.equal(d.w.location.hash, '#/diary/files');
    assert.equal(d.q('[role="dialog"]'), null, 'the menu closed');
  });
});

test('the tab bar hides for the on-screen keyboard, and stays through pinch-zoom (the phone\'s only menu)', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const listeners = new Set();
    const vv = { height: d.w.innerHeight, scale: 1, addEventListener: (_, f) => listeners.add(f), removeEventListener: (_, f) => listeners.delete(f) };
    Object.defineProperty(d.w, 'visualViewport', { configurable: true, value: vv });
    Object.defineProperty(d.w.document.documentElement, 'clientHeight', { configurable: true, value: d.w.innerHeight }); // jsdom lays nothing out
    await phoneShell(d, { settled: 500 });
    const resize = async (height, scale) => { Object.assign(vv, { height, scale }); await d.act(async () => { listeners.forEach((f) => f()); }); await d.settle(60); };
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

test('T2 L2-3976: the Engine page has one name, "Models", in the pill and at the top of Settings', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d, { settled: 600 });
    const pill = d.q('[data-engine-entry] button');
    assert.ok(pill, 'the engine pill');
    const name = pill.getAttribute('aria-label') || pill.textContent;
    assert.match(name, /Models/, `the pill is named Models (${name})`);
    assert.doesNotMatch(name, /Engine/);
  });
});

test('the Simple preset has the same bar (no Chat / Tasks / Make bar) and keeps Make in the Agents menu', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await phoneShell(d);
    assert.deepEqual(tabNames(d), ['Agents', 'Chat', 'Diary', 'Settings']);
    await openMenu(d);
    assert.ok(d.byText('[data-phone-menu] button', 'Make'), 'Make is a row in the menu');
  });
});

test('source: the bottom bar has one definition, with no per-mode or per-preset branch, and a phone draws no header row and no More sheet', () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  assert.match(src, /const PHONE_TABS = \[/);
  assert.doesNotMatch(src, /data-agent-tab|data-simple-tab="tasks"|MoreAgentStop|data-more-agent-stop/, 'no agent-mode tab branch, no simple-preset tab branch');
  assert.doesNotMatch(src, /moreOpen|data-more-|MoreHorizontal/, 'no More sheet');
  assert.match(src, /\{!isMobile && <SlimMenu /, 'the slim menu is drawn only above the phone breakpoint');
  assert.match(src, /\{!isMobile && hasMenu && \(/, 'and so is the second menu');
  assert.doesNotMatch(fs.readFileSync(path.join(V2, 'shell', 'AgentStop.tsx'), 'utf8'), /MoreAgentStop/);
});
