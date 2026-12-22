'use strict';
// L38 PR 3, "One sidebar skeleton + profile footer" (audit §F row 3). One rail in every mode: the same parts in the same order, only the list changes;
// no More fold; no Models / Hermes / Scheduled / Assistants rows; New task and Tasks are one entry; ⌘K opens a visible search box in every mode;
// one profile button replaces the Settings row and the account row; Settings opened from Agents keeps the Agents rail; the Simple and Pro bars use the
// same fixed modes and the single Engine entry. jsdom through Vite SSR with a fetch stub (not a real browser); synthetic data only.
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
const now = Date.now();
const handler = (rel) => {
  if (rel === '/api/workspace') return { projects: [{ id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }], freeChats: [{ id: 'c1', title: 'Dinner ideas', updatedAt: now, createdAt: 1 }] };
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [{ id: 'r1', title: 'Synthetic run', channel: 'brief', state: 'done', elapsedMs: 1, bucket: 'today', createdAt: now - 60000 }] };
  if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/chats/search')) return { chats: [] };
  return undefined;
};
const E = (d) => d.React.createElement;

async function mountShell(d) {
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const h = E(d);
  await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(AgentsAvailabilityProvider, null, h(AppShell))))));
  await d.settle(300);
}
const rail = (d) => d.q('nav[data-rail-mode]');
/** The rail's parts, in order: the same four in every mode. */
const skeleton = (d) => [...rail(d).children].map((c) => c.className.split(' ')[0]);
const railButtons = (d) => [...rail(d).querySelectorAll('button')].map((b) => (b.getAttribute('aria-label') || b.textContent).trim());

test('model: the rail draws the list of the mode (one mode-of-route function, in mode-intent), and the clamp to the modes a person has stays in AppShell', async () => {
  const m = await server.ssrLoadModule('/src/v2/shell/rail-mode.ts');
  const mi = await server.ssrLoadModule('/src/v2/shell/mode-intent.ts');
  assert.equal(m.railModeOf(mi.modeOfRoute('agents', null)), 'agents');
  assert.equal(m.railModeOf(mi.modeOfRoute('diary', null)), 'diary');
  for (const s of ['chat', 'projects']) assert.equal(m.railModeOf(mi.modeOfRoute(s, null)), 'chat', s);
  assert.equal(m.railModeOf(mi.modeOfRoute('agents', 'hermes')), 'agents', 'an embedded app is Agents');
  assert.equal(m.railModeOf('classic'), 'chat');
});

test('the rail is one skeleton: the same parts in the same order in Chat, Agents and Diary, with one Search, one primary action slot and one profile button', async () => {
  const seen = {};
  for (const [hash, mode] of [['#/chat', 'chat'], ['#/agents', 'agents'], ['#/diary', 'diary']]) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => rail(d)?.getAttribute('data-rail-mode') === mode, { what: `the ${mode} rail` });
      seen[mode] = skeleton(d);
      assert.equal(rail(d).querySelectorAll('[data-rail-search]').length, 1, `${mode}: one Search`);
      assert.equal(rail(d).querySelectorAll('[data-profile-button]').length, 1, `${mode}: one profile button`);
      assert.equal(rail(d).querySelector('[data-rail-list]').getAttribute('data-rail-list'), mode);
      // Search first, then the primary action, then the mode's list, then the profile button last.
      const all = [...rail(d).querySelectorAll('[data-rail-search], [data-rail-list], [data-profile-button]')].map((n) => (n.hasAttribute('data-rail-search') ? 'search' : n.hasAttribute('data-rail-list') ? 'list' : 'profile'));
      assert.deepEqual(all, ['search', 'list', 'profile'], `${mode}: search, list, profile`);
    });
  }
  assert.deepEqual(seen.chat, ['side-head', 'side-top', 'side-scroll', 'side-foot']);
  assert.deepEqual(seen.agents, seen.chat, 'Agents has the same parts in the same order as Chat');
  assert.deepEqual(seen.diary, seen.chat, 'Diary has the same parts in the same order as Chat');
});

test('no More fold and no Models, Hermes, Scheduled or Assistants rows, in Chat and in Agents, even with Hermes and n8n answering', async () => {
  for (const hash of ['#/chat', '#/agents']) {
    await withDom(server, { role: 'admin', hash, handler: (rel) => (rel.startsWith('/api/workspaces/health') || rel.includes('/health') ? { ok: true } : handler(rel)) }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => rail(d), { what: 'the rail' });
      await d.settle(200);
      const names = railButtons(d);
      for (const banned of ['More', 'Models', 'Hermes', 'Scheduled', 'Assistants']) {
        assert.ok(!names.includes(banned), `${hash}: the rail has no "${banned}" row (${names.join(' | ')})`);
      }
      assert.equal(rail(d).querySelector('[data-rail-more], .more-fold, [aria-controls="rail-more"]'), null, `${hash}: no More fold`);
      // Models is the Engine pill's page now: the rail never links to it.
      assert.equal(rail(d).querySelector('[data-more-engine]'), null);
    });
  }
});

test('Agents: Everything, Tasks and Make are the 3 top rail entries; Chat has none of them', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    assert.deepEqual(railButtons(d).filter((n) => n === 'Everything' || n === 'Tasks' || n === 'Make'), [], 'Chat has no Agents top entries');
    await d.click(d.byText('[data-mode="agent"]', 'Agents'));
    await d.waitFor(() => rail(d)?.getAttribute('data-rail-mode') === 'agents', { what: 'the Agents rail' });
    assert.deepEqual(railButtons(d).filter((n) => n === 'Everything' || n === 'Tasks' || n === 'Make'), ['Everything', 'Tasks', 'Make'], 'exact 3 top entries in Agents mode');
    d.w.location.hash = '#/agents/tasks';
    await d.settle(60);
    await d.click(d.byText('nav[data-rail-mode] button', 'Everything'));
    assert.equal(d.w.location.hash, '#/agents', 'Everything goes to the feed and composer');
    await d.click(d.byText('nav[data-rail-mode] button', 'Tasks'));
    assert.equal(d.w.location.hash, '#/agents/tasks', 'Tasks goes to the list');
    await d.click(d.byText('nav[data-rail-mode] button', 'Make'));
    assert.equal(d.w.location.hash, '#/make', 'Make opens #/make');
  });
});

test('the account and Settings share the foot of the rail, and both ways into Settings keep the Agents rail', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => rail(d)?.getAttribute('data-rail-mode') === 'agents', { what: 'the Agents rail' });
    const settings = [...rail(d).querySelectorAll('button')].filter((b) => /^Settings$/.test((b.getAttribute('aria-label') || b.textContent).trim()));
    assert.equal(settings.length, 1, 'one Settings button');
    assert.ok(settings[0].closest('.side-foot').querySelector('[data-profile-button]'), 'beside the account');
    const profile = rail(d).querySelector('[data-profile-button]');
    assert.match(profile.getAttribute('aria-label'), /^Account: /);
    // Radix opens a menu on Enter (jsdom has no pointer events).
    await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const items = await d.waitFor(() => { const n = d.qa('[role=menuitem]'); return n.length ? n : null; }, { what: 'the profile menu' });
    assert.deepEqual(items.map((i) => i.textContent.trim()), ['Settings', 'Sign out']);
    await d.click(items[0]);
    await d.waitFor(() => d.w.location.hash.startsWith('#/settings'), { what: 'Settings' });
    await d.settle(100);
    assert.equal(rail(d).getAttribute('data-rail-mode'), 'agents', 'Settings opened from Agents keeps the Agents rail');
    assert.ok(rail(d).querySelector('[data-rail-list="agents"]'), 'and the Agents list');
    assert.equal(d.q('.mode-switch [data-mode][aria-current]').getAttribute('data-mode'), 'agent', 'the mode switch still says Agents');
  });
  await withDom(server, { role: 'admin', hash: '#/diary', handler }, async (d) => {
    await mountShell(d);
    await d.click(await d.waitFor(() => rail(d)?.querySelector('[data-rail-settings]'), { what: 'the Settings button' }));
    await d.waitFor(() => d.w.location.hash.startsWith('#/settings'), { what: 'Settings from the button' });
    assert.equal(rail(d).getAttribute('data-rail-mode'), 'diary');
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    d.w.location.hash = '#/settings/appearance';
    await d.settle(150);
    assert.equal(rail(d).getAttribute('data-rail-mode'), 'chat', 'Settings opened from Chat keeps the Chat rail');
  });
});

test('⌘K opens a visible search box in every mode (in Agents it used to focus a field hidden in the collapsed More fold)', async () => {
  for (const hash of ['#/chat', '#/agents', '#/diary']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => rail(d), { what: 'the rail' });
      assert.equal(d.q('input[data-palette-input]'), null, `${hash}: closed at first`);
      await d.act(async () => { d.w.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true, cancelable: true })); });
      const input = await d.waitFor(() => d.q('input[data-palette-input]'), { what: 'the palette input' });
      assert.ok(input.closest('[role="dialog"]'), `${hash}: it is in a dialog on top of the page, not inside a fold`);
      assert.equal(input.closest('[hidden]'), null, `${hash}: nothing hides it`);
      // Typing finds a chat and a place; Enter opens the first hit.
      await d.setValue(input, 'dinner');
      await d.settle(80);
      assert.match(d.q('[role="listbox"]').textContent, /Dinner ideas/);
      await d.setValue(d.q('input[data-palette-input]'), 'diary');
      await d.settle(80);
      await d.click(d.byText('[data-palette-item]', 'Diary'));
      assert.equal(d.w.location.hash, '#/diary', `${hash}: a place opens`);
      assert.equal(d.q('input[data-palette-input]'), null, 'and the palette closes');
    });
  }
});

test('T2 L3: the palette finds Settings and the other pages by their name ("sett", "model", "task"), not only while the box is empty', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => rail(d), { what: 'the rail' });
    await d.act(async () => { d.w.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true, cancelable: true })); });
    const input = await d.waitFor(() => d.q('input[data-palette-input]'), { what: 'the palette input' });
    const labels = async (q) => { await d.setValue(d.q('input[data-palette-input]'), q); await d.settle(80); return [...d.qa('[data-palette-item] [data-testid="palette-label"]')].map((n) => n.textContent.trim()); };
    assert.ok((await labels('sett')).includes('Settings'), '"sett" lists Settings');
    assert.ok((await labels('model')).includes('Models'), '"model" lists the Models page');
    assert.ok((await labels('new t')).includes('New task'), '"new t" lists New task');
    await d.click(d.byText('[data-palette-item]', 'New task'));
    assert.equal(d.w.location.hash, '#/agents');
    await d.act(async () => { d.w.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true, cancelable: true })); });
    await d.waitFor(() => d.q('input[data-palette-input]'), { what: 'the palette again' });
    await labels('sett');
    await d.click(d.byText('[data-palette-item]', 'Settings'));
    await d.waitFor(() => d.w.location.hash.startsWith('#/settings'), { what: 'Settings opens' });
    void input;
  });
});

test('the rail Search button opens the same palette (and the Rail has no inline filter field of its own any more)', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => rail(d), { what: 'the rail' });
    await d.click(rail(d).querySelector('[data-rail-search]'));
    assert.ok(await d.waitFor(() => d.q('input[data-palette-input]'), { what: 'the palette' }));
  });
});

test('No duplicate Simple bar, no sidebar waveform icon, and no second Engine entry in Pro bar (L43)', async () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  assert.doesNotMatch(src, /data-simple-bar/, 'the duplicate second mode row is removed');
  const railSrc = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.doesNotMatch(railSrc, /data-live-panel-toggle/, 'the duplicate sidebar waveform icon is removed');
  const pro = src.slice(src.indexOf('data-pro-status-bar'), src.indexOf('</main>'));
  assert.doesNotMatch(pro, /data-pro-status-engine|go\('engine'/, 'the Pro bar has no Engine button: the pill at the top right is the one entry');
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    void useLayout;
    const m = await d.ssr('/src/v2/shell/layout-model.ts');
    const simpleLayout = m.applyLayoutPreset(m.DEFAULT_LAYOUT, 'simple');
    assert.equal(simpleLayout.quickPills, 'hide', 'the stored setting still exists, but nothing reads it: the Engine pill is always drawn');
  });
});

test('the Engine pill is always drawn, for everyone, whether the engine is up or down: it is the one way into Engine', async () => {
  for (const up of [true, false]) {
    await withDom(server, { role: 'member', hash: '#/chat', handler: (rel) => (rel.startsWith('/api/stats') ? { up, gpuPercent: 0 } : handler(rel)) }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => rail(d), { what: 'the shell' });
      await d.settle(150);
      const pill = d.q('[data-engine-entry] button');
      assert.ok(pill, `engine ${up ? 'up' : 'down'}: the Engine pill is there`);
      assert.equal(pill.textContent, 'Engine', 'named Engine in the strip (the approved desktop mockup)');
      assert.ok(pill.closest('.mode-header [data-workspace-right]'), 'and it is in the strip, not in the page head');
      await d.click(pill);
      assert.equal(d.w.location.hash, '#/chat', 'clicking the Engine pill opens the drawer over the current page without navigating away');
      const settingsBtn = await d.waitFor(() => d.q('[data-engine-drawer-settings]'), { what: 'Engine drawer Model settings button', timeout: 3000 });
      await d.click(settingsBtn);
      await d.waitFor(() => d.w.location.hash === '#/settings/engine', { what: 'Model settings opens the Models page', timeout: 3000 });
    });
  }
});

test('source: the rail has Settings beside the account and in its menu, no Models/Hermes/Scheduled/Assistants entries and no More fold', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.doesNotMatch(rail, /more-fold|rail-more|\bAgentRailSections|\bRailSections|AccountRow|RAIL_SEARCH_EVENT/);
  assert.doesNotMatch(rail, /'rail\.scheduled'|TOP_ACTIONS|pick\('hermes'\)|setModeIntent/);
  assert.equal((rail.match(/onSelect=\{onSettings\}/g) || []).length, 1, 'once in the account menu');
  assert.equal((rail.match(/onClick=\{onSettings\}/g) || []).length, 1, 'and one button beside the account');
});
