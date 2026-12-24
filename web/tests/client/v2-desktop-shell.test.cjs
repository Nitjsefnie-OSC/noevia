'use strict';
// The computer's frame (Dec 2026): one slim menu that is always there, beside it the second menu of the entry you are on, and the page on its reading column.
// The phone keeps its own frame. jsdom through Vite SSR with a fetch stub; made-up data.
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

const second = (d) => d.q('#v2-second-menu');
const isOut = (d) => second(d)?.hasAttribute('data-open') ?? false;
const entry = (d, mode) => d.q(`[data-slim-menu] [data-mode="${mode}"]`);

test('the slim menu: Agents, Chat, Diary, Make, then Settings; no strip, no second Engine; Make has no second menu', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => entry(d, 'agent'), { what: 'the menu' });
    assert.equal(d.q('[data-shell]').getAttribute('data-shell'), 'desktop');
    assert.deepEqual(d.qa('[data-slim-menu] a').map((a) => a.getAttribute('data-mode')), ['agent', 'classic', 'diary', 'make', 'settings']);
    assert.equal(d.qa('.mode-header, .mode-switch, header.top [data-engine-entry]').length, 0);
    assert.equal(entry(d, 'classic').getAttribute('aria-expanded'), 'true');
    assert.equal(entry(d, 'classic').getAttribute('aria-controls'), second(d).id);
    assert.equal(entry(d, 'agent').hasAttribute('aria-expanded'), false, 'only the entry you are on has a menu to open');
    await d.click(entry(d, 'make'));
    await d.waitFor(() => d.w.location.hash === '#/make', { what: 'Make' });
    await d.waitFor(() => entry(d, 'make').getAttribute('aria-current') === 'page', { what: 'Make to be current' });
    assert.equal(!second(d), true, 'everything Make offers is on its page');
  });
});

test('pressing the entry you are on slides its second menu away and back; each entry remembers its own', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => entry(d, 'agent') && isOut(d), { what: 'the Chat menu' });
    await d.click(entry(d, 'classic'));
    assert.equal(isOut(d), false);
    assert.equal(second(d).hasAttribute('inert'), true, 'nothing in it can take the focus');
    assert.equal(d.w.location.hash, '#/chat', 'and the page stays');
    await d.click(entry(d, 'diary'));
    await d.waitFor(() => d.q('nav[data-rail-mode="diary"]'), { what: 'the Diary menu' });
    assert.equal(isOut(d), true, 'Diary has its own answer');
    await d.click(entry(d, 'classic'));
    await d.waitFor(() => d.q('nav[data-rail-mode="chat"]'), { what: 'the Chat menu' });
    assert.equal(isOut(d), false, 'Chat kept its own');
    assert.deepEqual(JSON.parse(d.w.localStorage.getItem('noevia.v2.secondMenus')), { chat: false });
    await d.click(entry(d, 'classic'));
    assert.equal(isOut(d), true);
  });
});

test('a click on the empty page puts the second menu away; one on a control, on words or in the writing box does not', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('main textarea') && isOut(d), { what: 'a new chat' });
    await d.click(d.q('main textarea'));
    await d.click(d.q('main [data-control="model"] button'));
    assert.equal(isOut(d), true, 'still out while you work');
    await d.click(d.q('main h1'));
    assert.equal(isOut(d), true, 'words are there to be selected');
    await d.click(d.q('main'));
    assert.equal(isOut(d), false);
  });
});

test('the button in the second menu puts it away and hands the focus to its entry', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    const close = await d.waitFor(() => d.q('nav[data-rail-mode="chat"] [aria-label="Collapse sidebar"]'), { what: 'the button' });
    close.focus();
    await d.click(close);
    assert.equal(isOut(d), false);
    assert.equal(d.w.document.activeElement === entry(d, 'classic'), true, `the focus is on ${d.w.document.activeElement?.outerHTML.slice(0, 80)}`);
  });
});

test("Chat's menu: Search with the close button on the same row, New chat, Projects, Recent chats, Archived chats, then the account", async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d);
    const rail = await d.waitFor(() => d.q('nav[data-rail-mode="chat"]'), { what: 'the menu' });
    await d.waitFor(() => rail.querySelector('[data-chat-row="c1"]'), { what: 'the chats' });
    assert.deepEqual(names(rail.querySelector('.side-head')), ['Search chats', 'Collapse sidebar']);
    assert.deepEqual(names(rail.querySelector('.side-top')), ['New chat']);
    assert.deepEqual(labels(d), ['Projects', 'Recent chats']);
    assert.equal(rail.querySelector('.side-archive').textContent, 'Archived chats · 1');
    assert.deepEqual(names(rail.querySelector('.side-foot')).map((n) => n.split(':')[0]), ['Account']);
    await d.click(rail.querySelector('.side-archive'));
    await d.waitFor(() => rail.querySelector('[data-chat-row="c2"]'), { what: 'the archived chat' });
    assert.deepEqual(labels(d), ['Projects', 'Archived']);
  });
});

test('decisions that wait for you are said on Code in the slim menu, without a badge; the line above every other page shows them', async () => {
  const base = handlerWith(CHATS);
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/features' ? { flags: { agents: true, codeHarness: true }, features: [] } : rel.startsWith('/api/code/active') ? { tasks: ['t1', 't2'].map((id) => ({ id, projectId: 'p1', projectName: 'Weekend trips', title: 'A made-up task', status: 'waiting_approval', stage: 'edit', updatedAt: now, approvalAction: 'write file' })) } : base(rel)) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => /2/.test(entry(d, 'code')?.querySelector('.sr-only')?.textContent ?? ''), { what: 'the count', timeout: 4000 });
    assert.equal(d.q('[data-slim-menu] .slim-badge'), null);
    assert.match(d.text(), /2 code tasks need your decision/);
    assert.ok(entry(d, 'code').querySelector('.sr-only').textContent, 'and in words');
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
    assert.equal(d.qa('header.top').length, 0);
    assert.match(d.w.document.title, /^Make/, 'the tab still names the page');
    d.w.location.hash = '#/chat';
    const head = await d.waitFor(() => d.q('header.top'), { what: 'the chat head' });
    assert.equal(head.querySelector('.title').textContent, 'New chat');
    assert.equal(head.getAttribute('data-head-width'), 'prose');
  });
});

test('a phone keeps its own frame: no slim menu, Engine in the page bar as "Models", its own list names', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerWith(CHATS) }, async (d) => {
    await mountShell(d, { mobile: true });
    assert.equal(d.q('[data-shell]').getAttribute('data-shell'), 'phone');
    assert.equal(d.q('header.top').lastElementChild.textContent, 'Models');
    await d.click(d.q('main [data-menu-button]'));
    const sheet = await d.waitFor(() => d.q('[role="dialog"][data-phone-menu] [data-rail-list]'), { what: 'the menu' });
    assert.deepEqual([...sheet.querySelectorAll('.side-label > :first-child')].map((n) => n.textContent.trim()), ['Projects', 'All']);
    assert.equal(sheet.querySelectorAll('.side-archive').length, 0);
    assert.equal(d.qa('[data-slim-menu], #v2-second-menu').length, 0);
  });
});

test('every desktop-only rule is scoped to the desktop frame, so a phone cannot pick one up', () => {
  const read = (f) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8');
  const tokens = read('tokens.css');
  assert.match(tokens, /\[data-shell="desktop"\] \{ --composer-max: var\(--prose-max\) \}/, 'the writing box is as wide as the reading column');
  assert.match(tokens, /--prose-max: 720px/);
  assert.match(tokens, /--rail-w: 260px/);
  assert.match(read('prototype.css'), /\[data-shell="desktop"\] \.dock \{ padding-bottom: var\(--sp-6\) \}/, '24px above the bottom edge');
  assert.match(tokens, /--slim-w: 66px/);
  assert.match(read('shell/slim-menu.css'), /@media print \{ \[data-shell="desktop"\] \[data-menu-open\] > main \{ margin-inline-start: 0 \} \.slim-menu \{ display: none \} \}/, 'paper has no menu, and no room for one');
  assert.match(tokens, /:root\[data-density="compact"\] \[data-shell="desktop"\] \.side \{ --row-h: 28px/, 'compact rows stay compact');
});
