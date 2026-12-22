'use strict';
// The desktop frame from the approved mockup (Dec 2026): one strip across the window (home once, the modes, Engine), a sidebar whose first row is Search with the
// collapse button beside it, and the page head without a second Engine or home link. The phone keeps its own frame. jsdom through Vite SSR with a fetch stub; made-up data.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const chat = (id, title, extra = {}) => ({ id, title, updatedAt: now, createdAt: 1, ...extra });
const handlerWith = (freeChats) => (rel) => {
  if (rel === '/api/workspace') return { projects: [{ id: 'p1', name: 'Weekend trips', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }], freeChats };
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return undefined;
};
const CHATS = [chat('c1', 'Before the train'), chat('c2', 'An old list', { archived: true })];

async function mountShell(d, { mobile = false } = {}) {
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  if (mobile) d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const h = d.React.createElement;
  await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(AgentsAvailabilityProvider, null, h(AppShell))))));
  await d.settle(300);
}
const names = (el) => [...el.querySelectorAll('button')].map((b) => (b.getAttribute('aria-label') || b.textContent).trim());
const labels = (d) => [...d.q('nav[data-rail-mode]').querySelectorAll('.side-label > :first-child')].map((n) => n.textContent.trim());

test('one strip: home once, the modes, and Engine at its end; the page head has neither', async () => {
  for (const hash of ['#/chat', '#/diary', '#/make']) {
    await withDom(server, { role: 'admin', hash, handler: handlerWith(CHATS) }, async (d) => {
      await mountShell(d);
      await d.waitFor(() => d.q('.mode-switch [data-mode]'), { what: 'the strip' });
      assert.equal(d.q('[data-shell]').getAttribute('data-shell'), 'desktop');
      assert.equal(d.qa('[data-brand-home]').length, 1, `${hash}: one way home`);
      assert.ok(d.q('.mode-header [data-brand-home]'), 'in the strip, also while no other workspace answers');
      assert.equal(d.q('[data-workspace-bar]'), null, 'no other workspace is offered');
      assert.equal(d.qa('[data-engine-entry]').length, 1, `${hash}: one Engine`);
      assert.equal(d.q('[data-workspace-right]').lastElementChild, d.q('[data-engine-entry]'), 'the last thing in the strip');
      assert.equal(d.q('header.top [data-engine-entry]'), null);
    });
  }
});

test('the sidebar: Search with collapse on the same row, New chat, Projects, Recent chats, Archived chats, then the account with Settings', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    const rail = await d.waitFor(() => d.q('nav[data-rail-mode="chat"]'), { what: 'the sidebar' });
    await d.waitFor(() => rail.querySelector('[data-chat-row="c1"]'), { what: 'the chats' });
    assert.deepEqual(names(rail.querySelector('.side-head')), ['Search chats', 'Collapse sidebar']);
    assert.deepEqual(names(rail.querySelector('.side-top')), ['New chat']);
    assert.deepEqual(labels(d), ['Projects', 'Recent chats']);
    assert.equal(rail.querySelector('.side-archive').textContent, 'Archived chats · 1');
    assert.deepEqual(names(rail.querySelector('.side-foot')).map((n) => n.split(':')[0]), ['Account', 'Settings']);
    await d.click(rail.querySelector('.side-archive'));
    await d.waitFor(() => rail.querySelector('[data-chat-row="c2"]'), { what: 'the archived chat' });
    assert.deepEqual(labels(d), ['Projects', 'Archived']);
    await d.click(rail.querySelector('[aria-label="Collapse sidebar"]'));
    assert.equal(rail.getAttribute('data-rail-collapsed'), 'true');
    assert.deepEqual(names(rail.querySelector('.side-foot')).map((n) => n.split(':')[0]), ['Account', 'Settings'], 'collapsed keeps both');
    assert.equal(JSON.parse(d.w.localStorage.getItem('noevia.v2.railCollapsed')), true, 'and is remembered');
  });
});

test('pinned chats come first, under their own heading, and the filter stays with Recent chats', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith([...CHATS, chat('c3', 'Spare room plans', { pinned: true })]) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-chat-row="c3"]'), { what: 'the pinned chat' });
    assert.deepEqual(labels(d), ['Projects', 'Pinned', 'Recent chats']);
    assert.deepEqual([...d.qa('[data-chat-row]')].map((r) => r.getAttribute('data-chat-row')), ['c3', 'c1']);
  });
});

test('a page that opens with its own large heading does not get its name twice; a chat keeps its head', async () => {
  await withDom(server, { role: 'admin', hash: '#/make', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('main h1'), { what: 'the Make page', timeout: 5000 });
    assert.equal(d.q('header.top'), null);
    assert.match(d.w.document.title, /^Make/, 'the tab still names the page');
    d.w.location.hash = '#/chat';
    const head = await d.waitFor(() => d.q('header.top'), { what: 'the chat head' });
    assert.equal(head.querySelector('.title').textContent, 'New chat');
    assert.equal(head.getAttribute('data-head-width'), 'prose');
  });
});

test('a phone keeps its own frame: no strip, Engine in the page bar as "Models", its own list names', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d, { mobile: true });
    assert.equal(d.q('[data-shell]').getAttribute('data-shell'), 'phone');
    assert.equal(d.q('.mode-header'), null);
    assert.equal(d.q('header.top').lastElementChild.textContent, 'Models');
    await d.click(d.q('[data-phone-tab="more"]'));
    const sheet = await d.waitFor(() => d.q('[data-more-sheet]'), { what: 'More' });
    assert.deepEqual([...sheet.querySelectorAll('.side-label > :first-child')].map((n) => n.textContent.trim()), ['Projects', 'All']);
    assert.equal(sheet.querySelector('.side-archive, [data-rail-settings]'), null);
  });
});

test('every desktop-only rule is scoped to the desktop frame, so a phone cannot pick one up', () => {
  const read = (f) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8');
  const tokens = read('tokens.css');
  assert.match(tokens, /\[data-shell="desktop"\] \{ --composer-max: var\(--prose-max\) \}/, 'the writing box is as wide as the reading column');
  assert.match(tokens, /--prose-max: 720px/);
  assert.match(tokens, /--rail-w: 260px/);
  assert.match(read('prototype.css'), /\[data-shell="desktop"\] \.dock \{ padding-bottom: var\(--sp-6\) \}/, '24px above the bottom edge');
  assert.match(tokens, /:root\[data-density="compact"\] \[data-shell="desktop"\] \.side \{ --row-h: 28px/, 'compact rows stay compact');
});
