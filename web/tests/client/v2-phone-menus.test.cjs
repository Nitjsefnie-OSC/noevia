'use strict';
// The phone's tabs and menus (owner, 22 Dec 2026): Agents, Chat, Diary and Settings at the bottom, and a menu for each of the first three that comes in from under the
// page. The rules of the swipe are tested as arithmetic, its wiring with made-up touches in jsdom; the real browser with real touch events is
// qa/v2-phone-menus.cjs. BEFORE is everything the old More sheet held: each has its place now, and this test holds the list. Synthetic data only.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
let model;
test.before(async () => { server = await startServer(); model = await server.ssrLoadModule('/src/v2/lib/phone-menu-model.ts'); });
test.after(async () => { await server.close(); });

test('the first movement of a touch: sideways towards open is the menu, up and down is a scroll, a little is nothing yet', () => {
  const { readMove } = model;
  assert.equal(readMove(5, 3, 0), 'wait');
  assert.equal(readMove(12, 2, 0), 'menu');
  assert.equal(readMove(-12, 2, 0), 'other', 'away, it does not go further away');
  assert.equal(readMove(-12, 2, 1), 'menu', 'out, it goes back');
  assert.equal(readMove(12, 2, 1), 'other');
  assert.equal(readMove(-12, 2, 0.4), 'menu', 'on its way it can be turned round');
  assert.equal(readMove(10, 12, 0), 'other', 'mostly vertical');
  assert.equal(readMove(11, 10, 0), 'other', 'a slant is a scroll');
});

test('where it comes to rest: a flick by its direction, a slow finger by the half', () => {
  const { restsOpen, speedAt, follow, spring } = model;
  assert.equal(restsOpen(0.2, 900, 288), true, 'a flick opens from almost nothing');
  assert.equal(restsOpen(0.9, -900, 288), false, 'a flick back closes from almost open');
  assert.equal(restsOpen(0.6, 0, 288), true);
  assert.equal(restsOpen(0.4, 0, 288), false);
  assert.equal(restsOpen(0.45, 200, 288), true, 'a slow finger that is still going a little further');
  assert.equal(speedAt([{ t: 0, x: 0 }, { t: 50, x: 50 }], 60), 1000);
  assert.equal(speedAt([{ t: 0, x: 0 }, { t: 50, x: 50 }], 400), 0, 'a finger that rested before letting go has no speed');
  assert.ok(speedAt([{ t: 0, x: 0 }, { t: 100, x: 200 }, { t: 210, x: 200 }, { t: 260, x: 150 }], 262) < 0, 'only the last moment counts: it turned round');
  assert.equal(follow(-0.3), 0);
  assert.equal(follow(0.5), 0.5);
  assert.ok(follow(2) <= 1.08, 'past fully out it only gives a little');
  for (const [from, v, to] of [[0, 0, 1], [1, 0, 0], [0.6, 3, 1], [0.4, -8, 0], [0.5, 40, 1]]) {
    let s = { p: from, v, done: false }; let n = 0; let low = 0;
    while (!s.done && n < 200) { s = spring(s.p, s.v, to, 1 / 60); low = Math.min(low, s.p); n++; }
    assert.equal(s.p, to, `the spring ends at ${to}`);
    assert.ok(n < 60, `in under a second (${n} frames)`);
    assert.ok(low >= 0, 'and never leaves a gap at the edge');
  }
});

const now = Date.now();
const handler = (rel) => {
  if (rel === '/api/workspace') return { projects: [{ id: 'p1', name: 'Allotment' }], freeChats: [{ id: 'c1', title: 'Before the train', updatedAt: now, createdAt: 1 }, { id: 'c2', title: 'An old list', updatedAt: 1, createdAt: 1, archived: true }] };
  if (rel === '/api/features') return { flags: { agents: true, workspaceHermes: true, workspaceNoviesPlace: true, workspaceNovieComputer: true, nativeWorkflows: true }, features: [] };
  if (rel === '/app/hermes/' || rel === '/app/novies-place/') return { ok: true };
  if (rel === '/api/specialists') return { specialists: [] };
  if (rel === '/api/channels') return { channels: [{ id: 'ch1', name: 'garden' }] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/agents/runs')) return { runs: [{ id: 'r1', title: 'Seeds for spring', channel: 'tasks', state: 'done', bucket: 'done', createdAt: now - 1000, archived: false }] };
  if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return undefined;
};
const noAgents = (rel) => (rel === '/api/features' ? { flags: { workspaceHermes: true, workspaceNoviesPlace: true, workspaceNovieComputer: true }, features: [] } : rel.startsWith('/api/agents') || rel === '/api/channels' ? undefined : handler(rel));

async function phone(d, { calm = true } = {}) {
  d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)' || (calm && q === '(prefers-reduced-motion: reduce)'), addEventListener() {}, removeEventListener() {} });
  Object.defineProperty(d.w.HTMLElement.prototype, 'offsetWidth', { configurable: true, get() { return this.hasAttribute('data-phone-menu') ? 288 : 0; } });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const load = async (file, name) => (await d.ssr(`/src/v2/${file}`))[name];
  const providers = [await load('lib/unfinished.tsx', 'UnfinishedProvider'), await load('data/workspace.tsx', 'WorkspaceProvider'), await load('data/active-tasks.tsx', 'ActiveTasksProvider'), await load('data/agents-availability.tsx', 'AgentsAvailabilityProvider'), await load('data/ai-availability.tsx', 'AiAvailabilityProvider'), await load('data/areas.tsx', 'AreasProvider')];
  const E = d.React.createElement;
  await d.mount(providers.reduceRight((child, P) => E(P, null, child), E(await load('shell/AppShell.tsx', 'AppShell'))));
  await d.waitFor(() => d.q('nav[data-phone-tabs]'), { what: 'the tabs' });
  await d.settle(700);
}
const menu = (d) => d.q('[role="dialog"][data-phone-menu]');
const openMenu = async (d) => { await d.click(d.q('main [data-menu-button]')); await d.waitFor(() => menu(d) && d.q('[data-phone-menu] [data-rail-list]'), { what: 'the menu' }); await d.settle(300); };

// Every entry and state of the old More sheet, and where it is now. `at` is the page the phone is on, `in` where to look.
const MENU = '[data-phone-menu]';
const LINKS = '[data-phone-settings-links]';
const row = (d, scope, name) => d.qa(`${scope} :is(button, a)`).find((b) => (b.getAttribute('aria-label') || b.textContent).trim().startsWith(name));
const BEFORE = [
  { was: 'Search chats', at: ['#/chat', '#/agents', '#/diary'], find: (d) => d.q(`${MENU} [data-rail-search]`) },
  { was: 'Close', at: ['#/chat'], find: (d) => d.q(`${MENU} [data-menu-close]`) },
  { was: 'Noevia, the logo as the link home', at: ['#/chat', '#/agents', '#/diary'], find: (d) => d.q(`${MENU} a[data-brand-home][href="#/agents"]`) },
  { was: "Novie's Place", at: ['#/agents'], find: (d) => row(d, MENU, "Novie's Place") },
  { was: "Novie's computer", at: ['#/agents'], find: (d) => row(d, MENU, "Novie's computer") },
  { was: 'Make', at: ['#/agents'], find: (d) => row(d, MENU, 'Make') },
  { was: 'Everything', at: ['#/agents'], find: (d) => row(d, MENU, 'Everything') },
  { was: 'Tasks', at: ['#/agents'], find: (d) => row(d, MENU, 'Tasks') },
  { was: 'Workflows, where they are on', at: ['#/agents'], find: (d) => row(d, MENU, 'Workflows') },
  { was: 'Channels, with adding one', at: ['#/agents'], find: (d) => d.q(`${MENU} [data-rail-channel="garden"]`) && d.q(`${MENU} [data-rail-add-channel]`) },
  { was: 'Sessions', at: ['#/agents'], find: (d) => d.q(`${MENU} [data-recent-run="r1"]`) },
  { was: 'Stop all agents', at: ['#/agents'], find: (d) => d.q(`${MENU} [data-agent-stop="running"] button`) },
  { was: 'New chat', at: ['#/chat'], find: (d) => row(d, MENU, 'New chat') },
  { was: 'Projects, each project and New project', at: ['#/chat'], find: (d) => row(d, MENU, 'Projects') && row(d, MENU, 'Allotment') && row(d, MENU, 'New project') },
  { was: 'Assistants', at: ['#/chat'], find: (d) => row(d, MENU, 'Assistants') },
  { was: 'Chats, with their own menu', at: ['#/chat'], find: (d) => d.q(`${MENU} [data-chat-row="c1"] a`) && d.q(`${MENU} [data-chat-row="c1"] [data-row-menu]`) },
  { was: 'Archived chats', at: ['#/chat'], find: (d) => row(d, MENU, 'Archived chats') },
  { was: 'Journal and Files', at: ['#/diary'], find: (d) => row(d, MENU, 'Journal') && row(d, MENU, 'Files') },
  { was: 'Settings', at: ['#/chat', '#/agents', '#/diary', '#/settings'], find: (d) => d.q('[data-phone-tabs] [data-phone-tab="settings"]') },
  { was: 'the account', at: ['#/settings'], find: (d) => d.q(`${LINKS} [data-phone-link="account"]`) },
  { was: 'Models', at: ['#/settings'], find: (d) => d.q(`${LINKS} [data-phone-link="engine"]`) },
  { was: 'Hermes, while it answers', at: ['#/settings'], find: (d) => d.q(`${LINKS} [data-phone-link="hermes"]`) },
  { was: 'the light of the engine', at: ['#/chat', '#/settings'], find: (d) => d.q('[data-phone-tab="settings"] [data-engine-light]') },
  { was: 'Open in a new tab, for an open app', at: ['#/workspace/hermes'], find: (d) => d.q('main a[data-workspace-new-tab][href="/app/hermes/"][target="_blank"]') },
];

test('nothing that was in More is lost: every entry has its place in a menu or in Settings', async () => {
  for (const hash of new Set(BEFORE.flatMap((b) => b.at))) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await phone(d);
      if (hash === '#/settings') await d.waitFor(() => d.q(LINKS), { what: 'the top of Settings' }); else await openMenu(d);
      const gone = BEFORE.filter((b) => b.at.includes(hash) && !b.find(d)).map((b) => b.was);
      assert.deepEqual(gone, [], `${hash}: missing`);
    });
  }
});

test('Sign out is on the account page that the first row of Settings opens', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings', handler }, async (d) => {
    await phone(d);
    await d.click(await d.waitFor(() => d.q('[data-phone-link="account"]'), { what: 'the account row' }));
    await d.waitFor(() => d.byText('[data-settings-page] button', 'Sign out'), { what: 'Sign out' });
    assert.equal(d.q(LINKS), null, 'the rows are only on the list, not on a page of Settings');
  });
});

test('without an Agents tab, Make is in the Chat menu, and Novie\'s Place and her computer are in Settings', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: noAgents }, async (d) => {
    await phone(d);
    assert.equal(d.q('[data-phone-tab="agent"]'), null);
    await openMenu(d);
    assert.ok(row(d, MENU, 'Make'));
    await d.click(d.q('[data-menu-close]'));
    await d.click(d.q('[data-phone-tab="settings"]'));
    await d.waitFor(() => d.q('[data-phone-link="novies-place"]'), { what: "Novie's Place in Settings" });
    assert.ok(d.q('[data-phone-link="novie-computer"]'), 'and her computer');
  });
});

test('n8n, which More held while Novie\'s Place is off, is in Settings', async () => {
  const withN8n = (rel) => (rel === '/api/features' ? { flags: { agents: true, workspaceN8n: true }, features: [] } : rel === '/app/n8n/' ? { ok: true } : handler(rel));
  await withDom(server, { role: 'admin', hash: '#/settings', handler: withN8n }, async (d) => {
    await phone(d);
    await d.waitFor(() => d.q('[data-phone-link="n8n"]'), { what: 'n8n in Settings' });
  });
});

test('Projects hidden in Settings > Layout still has its page in the menu', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ rail: [{ id: 'projects', visible: false }, { id: 'recents', visible: true }] }));
    await phone(d);
    await openMenu(d);
    await d.click(d.byText(`${MENU} .nav-i`, 'Projects'));
    assert.equal(d.w.location.hash, '#/projects');
  });
});

test('the light of the engine says on the tab, and in Settings, whether it is up', async () => {
  for (const [up, state, words] of [[true, 'up', /Engine idle/], [false, 'down', /Engine down/]]) {
    await withDom(server, { role: 'admin', hash: '#/settings', handler: (rel) => (rel === '/api/stats' ? { up } : handler(rel)) }, async (d) => {
      await phone(d);
      await d.waitFor(() => d.q(`[data-phone-tab="settings"] [data-engine-light][data-state="${state}"]`), { what: `the light: ${state}` });
      assert.match(d.q('[data-phone-tab="settings"]').textContent, words);
      assert.match(d.q('[data-phone-link="engine"]').textContent, words);
    });
  }
});

test('open, the menu is a named dialog, the page behind is out of reach, and Escape gives the focus back to the button', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    const button = d.q('main [data-menu-button]');
    assert.equal(button.getAttribute('aria-label'), 'Open menu');
    button.focus();
    await openMenu(d);
    assert.equal(menu(d).getAttribute('aria-label'), 'Chat menu');
    assert.equal(d.w.document.activeElement, menu(d));
    assert.equal(d.q('main').inert || d.q('main').hasAttribute('inert'), true);
    assert.equal(d.q('[data-phone-tabs]').hasAttribute('inert'), true);
    await d.act(async () => { menu(d).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    assert.equal(menu(d), null);
    assert.equal(d.q('main').hasAttribute('inert'), false);
    assert.equal(d.w.document.activeElement, button);
  });
});

test('the tab you are on opens its menu; an old link to the archived chats opens the Chat menu on them', async () => {
  await withDom(server, { role: 'admin', hash: '#/diary', handler }, async (d) => {
    await phone(d);
    await d.click(d.q('[data-phone-tab="diary"]'));
    assert.equal(menu(d).getAttribute('data-phone-menu'), 'diary');
  });
  await withDom(server, { role: 'admin', hash: '#/archived', handler }, async (d) => {
    await phone(d);
    await d.waitFor(() => menu(d) && d.q(`${MENU} [data-chat-row="c2"]`), { what: 'the archived chats' });
    assert.equal(d.w.location.hash, '#/chat');
  });
});

/** One made-up touch event on `el`; returns it, to see whether the page's own scrolling was stopped. */
const touch = async (d, el, type, x, y, t) => {
  const e = new d.w.Event(type, { bubbles: true, cancelable: type !== 'touchcancel' });
  const points = type === 'touchend' || type === 'touchcancel' ? [] : [{ identifier: 1, clientX: x, clientY: y, target: el }];
  Object.defineProperty(e, 'touches', { value: points }); Object.defineProperty(e, 'timeStamp', { value: t });
  await d.act(async () => { el.dispatchEvent(e); });
  return e;
};
const moved = (d) => Number((/translateX\((-?[\d.]+)px\)/.exec(d.q('.phone-page').style.transform) || [0, 0])[1]);

test('the page follows the finger, a redrawn page does not lose it, and what scrolls sideways itself keeps its touches', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phone(d);
    const box = d.w.document.createElement('p'); d.q('main').append(box);
    await touch(d, box, 'touchstart', 60, 300, 0);
    assert.equal((await touch(d, box, 'touchmove', 64, 301, 16)).defaultPrevented, false, 'nothing yet');
    assert.equal((await touch(d, box, 'touchmove', 80, 302, 32)).defaultPrevented, true, 'a swipe: the page does not scroll with it');
    await touch(d, box, 'touchmove', 180, 302, 200);
    assert.equal(moved(d), 100);
    box.remove();
    await touch(d, box, 'touchmove', 260, 302, 400);
    assert.equal(moved(d), 180, 'still under the finger');
    await touch(d, box, 'touchend', 0, 0, 600);
    assert.ok(menu(d), 'past half: open');
    assert.equal(moved(d), 288);
    const page = d.q('.phone-shade');
    await touch(d, page, 'touchstart', 330, 300, 1000);
    await touch(d, page, 'touchmove', 310, 300, 1016);
    await touch(d, page, 'touchmove', 250, 300, 1040);
    await touch(d, page, 'touchend', 0, 0, 1050);
    assert.equal(menu(d), null, 'a flick back closes it');
    // The first point of each: a wide table, a field with the focus, the edge of the screen, a mostly vertical move.
    const wide = d.w.document.createElement('div'); wide.style.overflowX = 'auto'; d.q('main').append(wide);
    Object.defineProperty(wide, 'scrollWidth', { value: 900 }); Object.defineProperty(wide, 'clientWidth', { value: 300 });
    const field = d.q('main textarea'); 
    const free = d.w.document.createElement('p'); d.q('main').append(free);
    for (const [name, el, x, dy, focus] of [['a wide table', wide, 60, 0], ['a field being typed in', field, 60, 0, true], ['the edge of the screen', free, 10, 0], ['a vertical move', free, 60, 90]]) {
      if (focus) el.focus();
      await touch(d, el, 'touchstart', x, 300, 2000);
      const e = await touch(d, el, 'touchmove', x + 60, 300 + dy, 2016);
      await touch(d, el, 'touchend', 0, 0, 2030);
      assert.equal(e.defaultPrevented, false, `${name}: left alone`);
      assert.equal(moved(d), 0, `${name}: the page stays`);
    }
  });
});

test('all nine languages have the words of the menu', () => {
  const fs = require('node:fs'); const path = require('node:path');
  for (const l of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const src = fs.readFileSync(path.join(__dirname, '../../src/v2/i18n/shell', `${l}.ts`), 'utf8');
    for (const k of ['open', 'close', 'name']) assert.match(src, new RegExp(`"shell\\.menu\\.${k}": "[^"]+"`), `${l} ${k}`);
    assert.doesNotMatch(src, /shell\.nav\.more|shell\.moreDescription/, `${l}: the old words are gone`);
  }
});
