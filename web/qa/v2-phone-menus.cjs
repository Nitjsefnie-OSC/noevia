#!/usr/bin/env node
// The phone's four tabs and the menu under the page, driven with real touch events (CDP) against the built app and the synthetic stub: it follows the finger, can be
// turned round, settles by speed and distance, leaves the system's edge, vertical scrolling, sideways scrollers, text selection and fields alone; keyboard and
// screen reader; right to left; reduced motion; large text; nine languages; nothing of the old More sheet lost.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-menus.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const PORT = takePort();
const BASE = `http://127.0.0.1:${PORT}`;
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const near = (a, b, by = 1.5) => Math.abs(a - b) <= by;

const now = Date.now();
const chat = (id, title, days, extra = {}) => ({ id, title, preview: '', updatedAt: now - days * 86400000, createdAt: 1, ...extra });
const TITLES = ['Before the train', 'Soup for six', 'Paint for the hallway', 'Which bike lock', 'Birthday ideas for Mira', 'Reading list', 'Tomatoes with brown spots', 'Letter to the landlord', 'A quiet weekend by the sea', 'Fixing the drawer', 'Names for the boat', 'Packing list'];
const CHATS = [...TITLES.map((n, i) => chat(`c${i}`, n, i)), chat('gone', 'An old list', 90, { archived: true })];
const PROJECTS = [{ id: 'p1', name: 'Allotment', pinned: true, chats: [], files: [] }, { id: 'p2', name: 'Kitchen', chats: [], files: [] }];
const WIDE = '| Day | Morning | Midday | Afternoon | Evening | Notes for the day |\n|---|---|---|---|---|---|\n| Saturday morning | Flower stalls and market | Late breakfast at the corner | Walk along the canal | Soup for six people | Bring the big pot along |\n';
const CODE = '```js\nconst plan = ["flower stalls", "late breakfast", "canal walk", "soup for six", "home by eleven", "call the landlord", "water the tomatoes"];\n```\n';
const HISTORY = [{ role: 'user', content: 'Can we fit in the market and a late breakfast?' }, { role: 'assistant', model: 'Synthetic-27B', content: `Yes. Start at the flower stalls, they sell out first.\n\n${WIDE}\n${CODE}\nYou will be at the platform by 11:30.` }, ...Array.from({ length: 6 }, (_, i) => [{ role: 'user', content: `And after that, stop ${i + 1}?` }, { role: 'assistant', model: 'Synthetic-27B', content: 'A slow walk along the canal, then soup. There is time for both, and the shop on the corner is open late.' }]).flat()];

async function open(browser, hash, { w = 390, h = 844, rtl = false, prefs = {}, script, workspace = true, ...ctxOpts } = {}) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark', ...ctxOpts });
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  if (workspace) {
    await ctx.route('**/api/workspace', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { projects: PROJECTS, freeChats: CHATS } }) : r.continue()));
    await ctx.route('**/api/chats/*/history', (r) => r.fulfill({ json: r.request().method() === 'GET' ? { history: HISTORY, revision: 'r1' } : { ok: true, revision: 'r2' } }));
  }
  await ctx.addInitScript(([dir, saved]) => {
    for (const k of Object.keys(saved)) localStorage.setItem(`noevia.v2.${k}`, JSON.stringify(saved[k]));
    if (dir) document.addEventListener('DOMContentLoaded', () => { document.documentElement.dir = 'rtl'; });
  }, [rtl, prefs]);
  if (script) await ctx.addInitScript(script);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${BASE}/ui-v2.html${hash}`);
  await p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 20000 });
  await p.waitForTimeout(900);
  const cdp = await ctx.newCDPSession(p);
  return { ctx, p, errors, cdp };
}
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };

/** One finger: down at the first point, through the rest `ms` apart, and up. `hold` waits before letting go, `during` runs before the finger lifts. */
async function finger(cdp, points, { ms = 16, hold = 0, during } = {}) {
  // The time on each touch is the one meant, so a busy machine does not turn a flick into a crawl.
  let at = Date.now() / 1000;
  const send = (type, pt, after = 0) => { at += after / 1000; return cdp.send('Input.dispatchTouchEvent', { type, timestamp: at, touchPoints: pt ? [{ x: pt[0], y: pt[1], id: 1 }] : [] }); };
  await send('touchStart', points[0]);
  for (const pt of points.slice(1)) { await new Promise((r) => setTimeout(r, ms)); await send('touchMove', pt, ms); }
  if (during) await during();
  if (hold) await new Promise((r) => setTimeout(r, hold));
  await send('touchEnd', null, hold + 4);
}
const line = (x0, y0, x1, y1, n) => Array.from({ length: n + 1 }, (_, i) => [x0 + ((x1 - x0) * i) / n, y0 + ((y1 - y0) * i) / n]);
const state = (p) => p.evaluate(() => {
  const page = document.querySelector('.phone-page'); const menu = document.querySelector('[data-phone-menu]');
  const m = new DOMMatrix(getComputedStyle(page).transform).m41;
  return { x: Math.round(m * 10) / 10, w: menu ? menu.offsetWidth : 0, open: !!menu && !menu.inert, out: document.querySelector('.phone-shell').hasAttribute('data-menu-out'), seen: menu ? getComputedStyle(menu).visibility : null, inert: document.querySelector('main').inert };
});
/** The page at rest after what was just done: the same place twice in a row, measured from now on. With `open`, that is also waited for, and the place that goes with it:
 *  a busy machine may not have begun to move yet. What does not come within five seconds is what the check then sees. */
const settled = async (p, open) => {
  await p.evaluate(() => { window.__last = undefined; });
  const rest = p.waitForFunction((want) => {
    const v = getComputedStyle(document.querySelector('.phone-page')).transform; const same = window.__last === v; window.__last = v;
    if (!same || want === null) return same;
    const menu = document.querySelector('[data-phone-menu]');
    return (!!menu && !menu.inert) === want && Math.abs(Math.abs(new DOMMatrix(v).m41) - (want ? menu.offsetWidth : 0)) < 1.5;
  }, open ?? null, { polling: 120, timeout: 5000 });
  await (open === undefined ? rest : rest.catch(() => undefined));
  return state(p);
};
const button = (p) => p.locator('main [data-menu-button]').first();
const openMenu = async (p) => { await button(p).tap(); const s = await settled(p, true); if (!s.open) throw new Error('the menu did not open'); return s; };
const rows = (p) => p.evaluate(() => [...document.querySelectorAll('[data-phone-menu] :is(button, a)')].filter((e) => e.getClientRects().length).map((e) => (e.getAttribute('aria-label') || e.textContent).trim()));

async function swipes(browser) {
  const { ctx, p, errors, cdp } = await open(browser, '#/chat/c0');
  const rest = await state(p);
  check(rest.x === 0 && !rest.open && !rest.out && rest.seen === 'hidden', `at rest the menu is out of sight (${JSON.stringify(rest)})`);
  const empty = await p.evaluate(() => { const r = [...document.querySelectorAll('[data-role="user"]')].pop().getBoundingClientRect(); return Math.round(r.top + r.height / 2); });
  // A slow drag: the page is under the finger all the way, and past half it stays.
  let mid;
  await finger(cdp, line(60, empty, 260, empty, 50), { ms: 24, during: async () => { mid = await state(p); } });
  check(mid.x > 170 && mid.x <= 200 && mid.out, `slow drag of 200: the page is under the finger (${mid.x})`);
  let s = await settled(p, true);
  check(s.open && near(s.x, s.w) && s.inert, `and past half it opens (${JSON.stringify(s)})`);
  await finger(cdp, line(340, 400, 160, 400, 40), { ms: 24 });
  s = await settled(p, false);
  check(!s.open && s.x === 0 && !s.out && !s.inert, `a slow drag back closes it (${JSON.stringify(s)})`);
  await finger(cdp, line(60, empty, 160, empty, 40), { ms: 24, hold: 160 });
  s = await settled(p, false);
  check(!s.open && s.x === 0, 'a slow drag of less than half goes back');
  // Flicks.
  await finger(cdp, line(60, empty, 150, empty, 5), { ms: 12 });
  s = await settled(p, true);
  check(s.open, 'a short flick opens it');
  await finger(cdp, line(250, 500, 160, 500, 5), { ms: 12 });
  s = await settled(p, false);
  check(!s.open, 'a short flick on the menu itself closes it');
  // Turned round half way.
  await finger(cdp, [...line(60, empty, 280, empty, 20), ...line(280, empty, 180, empty, 9).slice(1)], { ms: 14 });
  s = await settled(p, false);
  check(!s.open, 'a drag that turns round goes back, although it was past half');
  // Caught while it is still moving.
  await finger(cdp, line(60, empty, 180, empty, 5), { ms: 10 });
  await p.waitForTimeout(70);
  const going = await state(p);
  await finger(cdp, line(300, 420, 120, 420, 8), { ms: 12 });
  s = await settled(p, false);
  check(going.x > 0 && !s.open, `a finger catches it on its way and takes it back (${going.x} of ${going.w})`);
  // Mostly up and down: the page scrolls, the menu stays.
  const top = () => p.evaluate(() => [...document.querySelectorAll('main *')].filter((e) => e.scrollHeight > e.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(e).overflowY)).map((e) => e.scrollTop)[0]);
  const before = await top();
  let steady = true;
  await finger(cdp, line(90, 300, 190, 560, 20), { ms: 16, during: async () => { steady = (await state(p)).x === 0; } });
  await p.waitForTimeout(400);
  s = await state(p);
  check(steady && !s.open && !s.out && (await top()) < before, `a mostly vertical drag scrolls the page and leaves the menu alone (${before} to ${await top()})`);
  // The edges are the system's.
  await finger(cdp, line(6, empty, 260, empty, 12), { ms: 12 });
  s = await settled(p);
  check(!s.open && s.x === 0, 'a swipe from the edge of the screen is left to the system');
  await finger(cdp, line(260, 420, 60, 420, 12), { ms: 12 });
  s = await settled(p);
  check(!s.open && s.x === 0, 'a swipe to the left does nothing while the menu is away');
  check(errors.length === 0, `swipes: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function others(browser) {
  const { ctx, p, cdp, errors } = await open(browser, '#/chat/c0');
  for (const [name, sel] of [['a wide table', 'main .msg-a table'], ['a long line of code', 'main .msg-a pre']]) {
    const box = await p.locator(sel).first().evaluate((el) => {
      el.scrollIntoView({ block: 'center' });
      let s = el; while (s && !(s.scrollWidth > s.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(s).overflowX))) s = s.parentElement;
      if (!s) return null;
      s.dataset.wide = '1'; s.scrollLeft = 60; const r = s.getBoundingClientRect(); return { y: Math.round(r.top + r.height / 2), at: s.scrollLeft };
    });
    if (!box) { check(false, `${name}: nothing scrolls sideways in the test page`); continue; }
    await p.waitForTimeout(150);
    let still;
    await finger(cdp, line(120, box.y, 170, box.y, 8), { ms: 16, during: async () => { still = (await state(p)).x; } });
    await p.waitForTimeout(400);
    const after = await p.evaluate(() => { const e = document.querySelector('[data-wide]'); const v = e.scrollLeft; delete e.dataset.wide; return v; });
    const s = await state(p);
    check(still === 0 && !s.open && after < box.at, `${name} scrolls sideways itself (${box.at} to ${after}), the menu stays away`);
  }
  // Text that is selected, and a field being typed in.
  await p.evaluate(() => { const el = [...document.querySelectorAll('main .msg-a p')].pop(); el.scrollIntoView({ block: 'center' }); const r = document.createRange(); r.selectNodeContents(el); const s = getSelection(); s.removeAllRanges(); s.addRange(r); });
  const y = await p.evaluate(() => { const r = [...document.querySelectorAll('main .msg-a p')].pop().getBoundingClientRect(); return Math.round(r.top + r.height / 2); });
  await finger(cdp, line(80, y, 260, y, 10));
  let s = await settled(p);
  check(!s.open, 'while text is selected a sideways drag is not the menu');
  await p.evaluate(() => getSelection().removeAllRanges());
  const field = p.locator('textarea[aria-label="Message"]');
  await field.tap(); await field.fill('Bring the big pot along');
  const f = await field.boundingBox();
  await finger(cdp, line(f.x + 30, f.y + f.height / 2, f.x + 230, f.y + f.height / 2, 10));
  s = await settled(p);
  check(!s.open && (await field.inputValue()) === 'Bring the big pot along' && await field.evaluate((e) => e === document.activeElement), 'a drag inside the field being typed in stays in the field');
  check(errors.length === 0, `sideways: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
  // A slider: Settings has some, but that page has no menu; so one is put on the page.
  const two = await open(browser, '#/diary');
  await two.p.evaluate(() => { const i = document.createElement('input'); i.type = 'range'; i.id = 'qa-range'; i.value = '10'; i.style.cssText = 'display:block;width:300px;height:44px;margin:20px'; document.querySelector('main h1, main h2, main header').after(i); });
  const r = await two.p.locator('#qa-range').boundingBox();
  await finger(two.cdp, line(r.x + 40, r.y + 22, r.x + 240, r.y + 22, 10));
  s = await settled(two.p);
  check(!s.open && Number(await two.p.locator('#qa-range').inputValue()) > 40, `a slider moves and the menu stays away (${await two.p.locator('#qa-range').inputValue()})`);
  await two.ctx.close();
}

async function hands(browser) {
  const { ctx, p, errors } = await open(browser, '#/chat/c0');
  const b = await button(p).boundingBox();
  check(b.width >= 44 && b.height >= 44 && await button(p).getAttribute('aria-expanded') === 'false', `the menu button is 44 px and says it is closed (${b.width}x${b.height})`);
  await button(p).focus(); await p.keyboard.press('Enter');
  let s = await settled(p, true);
  const dlg = p.getByRole('dialog', { name: 'Chat menu' });
  check(s.open && await dlg.count() === 1 && await dlg.evaluate((e) => e.contains(document.activeElement)), 'Enter on the button opens it, and the focus is inside a dialog called "Chat menu"');
  await p.keyboard.press('Tab');
  const seen = [];
  for (let i = 0; i < 60; i++) { const at = await p.evaluate(() => { const a = document.activeElement; const m = document.querySelector('[data-phone-menu]'); return m.contains(a) ? (a.getAttribute('aria-label') || a.textContent).trim() : a === document.body ? null : `OUT ${a.outerHTML.slice(0, 80)}`; }); if (at) seen.push(at); if (at === 'Close menu' || at === null) break; await p.keyboard.press('Tab'); }
  check(!seen.some((x) => x.startsWith('OUT')) && seen.at(-1) === 'Close menu', `Tab stays in the menu and ends at Close menu (${seen.length} stops)`);
  await p.keyboard.press('Enter');
  s = await settled(p, false);
  check(!s.open && await button(p).evaluate((e) => e === document.activeElement), 'Close menu closes it and the focus is back on the button');
  await p.keyboard.press('Enter'); await settled(p, true); await p.keyboard.press('Escape');
  s = await settled(p, false);
  check(!s.open && await button(p).evaluate((e) => e === document.activeElement), 'Escape does the same');
  // A tap on the page beside it closes it and presses nothing there.
  await openMenu(p);
  const hash = await p.evaluate(() => location.hash);
  await p.touchscreen.tap(370, 815);
  s = await settled(p, false);
  check(!s.open && await p.evaluate(() => location.hash) === hash, 'a tap on the page beside it closes it; the Settings tab under the finger is not pressed');
  // The tab you are on opens its menu; Back puts it away.
  await p.locator('[data-phone-tab="classic"]').tap();
  s = await settled(p, true); check(s.open, 'a tap on the lit tab opens its menu');
  await p.locator('[data-phone-menu] [data-chat-row="c1"] a').tap();
  s = await settled(p, false);
  check(!s.open && await p.evaluate(() => location.hash) === '#/chat/c1', 'choosing a chat goes there and closes the menu');
  await openMenu(p); await p.goBack();
  s = await settled(p, false); check(!s.open && s.x === 0, 'Back puts the menu away');
  await openMenu(p); await p.locator('[data-phone-menu] [data-rail-search]').tap(); await p.locator('[data-palette]').waitFor();
  s = await settled(p, false); check(!s.open, 'Search closes the menu and opens the search box');
  check(errors.length === 0, `hands: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function nothingLost(browser) {
  const { ctx, p, errors } = await open(browser, '#/agents', { workspace: false });
  const names = await p.locator('nav[data-phone-tabs] button').evaluateAll((els) => els.map((e) => e.dataset.phoneTab));
  check(names.join() === 'agent,classic,diary,settings', `four tabs: ${names.join(', ')}`);
  await p.waitForTimeout(900);
  await openMenu(p);
  let r = await rows(p);
  for (const n of ['Noevia home', 'Search chats', 'Everything', 'Tasks', "Novie's Place", 'Make', 'Stop all agents']) check(r.some((x) => x.startsWith(n)), `Agents' menu has ${n}`);
  check(await p.locator('[data-phone-menu] [data-agent-channels-rail]').count() === 1, "Agents' menu has the channels");
  const foot = await p.locator('[data-phone-menu] [data-agent-stop]').boundingBox();
  check(foot && foot.y + foot.height <= 844, 'Stop all agents is in view without scrolling');
  await p.locator('[data-phone-menu]').getByRole('button', { name: 'Make' }).tap();
  await p.waitForFunction(() => location.hash === '#/make'); await settled(p, false);
  await openMenu(p); await p.locator('[data-phone-menu]').getByRole('button', { name: "Novie's Place" }).tap();
  await p.waitForFunction(() => location.hash === '#/workspace/novies-place'); await settled(p, false);
  await p.locator('[data-novies-place-caption]').waitFor({ timeout: 10000 }); await shot(p, 'novies-place');
  check(await p.locator('[data-workspace-new-tab]').count() === 1 && await p.locator('main [data-menu-button]').count() === 1, 'an open app has the menu button and "Open in a new tab" in its bar');
  await p.locator('[data-phone-tab="classic"]').tap(); await p.waitForTimeout(600);
  await openMenu(p); r = await rows(p);
  for (const n of ['Search', 'New chat', 'Projects', 'Assistants', 'Archived chats']) check(r.some((x) => x.startsWith(n)), `Chat's menu has ${n}`);
  await p.keyboard.press('Escape'); await settled(p, false);
  await p.locator('[data-phone-tab="diary"]').tap(); await p.waitForTimeout(700); await openMenu(p); r = await rows(p);
  for (const n of ['Journal', 'Files', 'Search chats']) check(r.some((x) => x.startsWith(n)), `Diary's menu has ${n}`);
  await p.keyboard.press('Escape'); await settled(p, false);
  await p.locator('[data-phone-tab="settings"]').tap(); await p.locator('[data-phone-settings-links]').waitFor({ timeout: 10000 });
  const links = await p.locator('[data-phone-link]').evaluateAll((els) => els.map((e) => e.dataset.phoneLink));
  check(links.join() === 'account,engine,hermes', `Settings starts with ${links.join(', ')}`);
  check(await p.locator('[data-phone-tab="settings"]').getAttribute('aria-current') === 'page' && await p.locator('nav[data-phone-tabs] [aria-current]').count() === 1 && await p.locator('[data-settings-modal]').count() === 0, 'Settings is a tab: lit, a page, the bar still there');
  check(await button(p).count() === 0, 'and it has no menu button');
  check(await p.locator('[data-phone-tab="settings"] [data-engine-light][data-state="up"]').count() === 1 && await p.locator('[data-phone-link="engine"] .dot.ok').count() === 1, "the engine's light is on the Settings tab and on Models");
  await p.locator('[data-phone-link="engine"]').tap(); await p.locator('#v2-engine-drawer, [data-engine-drawer]').first().waitFor({ timeout: 10000 });
  check(true, 'Models opens the engine sheet'); await p.keyboard.press('Escape'); await p.waitForTimeout(500);
  await p.locator('[data-phone-link="account"]').tap(); await p.waitForTimeout(900);
  check(await p.getByRole('button', { name: /Sign out/ }).count() > 0, 'the account page has Sign out');
  await p.locator('[data-phone-tab="settings"]').tap(); await p.locator('[data-phone-link="hermes"]').tap();
  await p.waitForFunction(() => location.hash === '#/workspace/hermes'); await p.waitForTimeout(500); await shot(p, 'hermes'); check(true, 'Hermes opens from Settings');
  check(errors.length === 0, `nothing lost: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function settingsTab(browser) {
  const { ctx, p } = await open(browser, '#/chat/c0');
  await p.locator('textarea[aria-label="Message"]').fill('Half a thought');
  const title = await p.title();
  const place = () => p.evaluate(() => [...document.querySelectorAll('main [data-slot="scroll-area-viewport"]')].find((e) => e.scrollHeight > e.clientHeight + 40)?.scrollTop);
  await p.evaluate(() => { [...document.querySelectorAll('main [data-slot="scroll-area-viewport"]')].find((e) => e.scrollHeight > e.clientHeight + 40).scrollTop = 300; }); await p.waitForTimeout(200);
  const read = await place();
  await p.locator('[data-phone-tab="settings"]').tap(); await p.locator('[data-settings-group-btn]').first().waitFor(); await p.locator('[data-phone-tab="classic"]').tap(); await p.waitForTimeout(500);
  check(near(await place(), read, 3), `back from Settings the chat is where it was read (${read}, now ${await place()})`);
  await p.locator('[data-phone-tab="settings"]').tap(); await p.locator('[data-settings-group-btn]').first().waitFor();
  check(await p.locator('[data-settings-group-btn]').count() === 6, 'Settings lists its six groups');
  await p.locator('[data-settings-search]').fill('backup');
  await p.setViewportSize({ width: 844, height: 390 }); await p.waitForTimeout(500);
  check(await p.locator('[data-settings-search]').first().inputValue() === 'backup', 'turning the phone keeps what was typed in Settings');
  await p.setViewportSize({ width: 390, height: 844 }); await p.waitForTimeout(500);
  await p.locator('[data-phone-tab="classic"]').tap(); await p.waitForTimeout(600);
  const again = { draft: await p.locator('textarea[aria-label="Message"]').inputValue(), title: await p.title(), hash: await p.evaluate(() => location.hash) };
  check(again.draft === 'Half a thought' && again.title === title && again.hash === '#/chat/c0', `back in Chat: the same chat, the draft and the page title (${JSON.stringify(again)}, was ${title})`);
  await ctx.close();
}

async function looks(browser) {
  const langs = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const fits = (p) => p.evaluate(() => {
    const small = [...document.querySelectorAll('[data-phone-menu]:not([inert]) :is(button, a), nav[data-phone-tabs] button, [data-phone-link], main .top button')].filter((e) => e.getClientRects().length && !e.matches('.phone-menu-close') && (e.getBoundingClientRect().height < 43.5 && (e.parentElement.getBoundingClientRect().height < 43.5 || e.tagName !== 'A'))).map((e) => `${(e.getAttribute('aria-label') || e.textContent).trim().slice(0, 20)} ${Math.round(e.getBoundingClientRect().height)}`);
    const cut = [...document.querySelectorAll('nav[data-phone-tabs] button > span:not(.sr-only, .tbadge, .tab-lit-icon), [data-phone-menu] .nav-i > span:not(.badge)')].filter((e) => e.getClientRects().length && e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent);
    return { side: document.documentElement.scrollWidth - innerWidth, small, cut };
  });
  // Four pages at a time.
  const jobs = [];
  const look = (tag, opts, { hashes = ['#/chat/c0'], shots = true } = {}) => {
    for (const hash of hashes) jobs.push(async () => {
      const { ctx, p, errors } = await open(browser, hash, opts);
      const name = `${tag}-${hash.split('/')[1]}`;
      if (shots) await shot(p, `${name}-page`);
      if (await button(p).count()) { await openMenu(p); if (shots) await shot(p, `${name}-menu`); }
      const f = await fits(p);
      check(f.side <= 0 && f.small.length === 0 && f.cut.length === 0 && errors.length === 0, `${name}: nothing too small, cut off or wider than the screen (${JSON.stringify(f)} ${errors.join('|')})`);
      await ctx.close();
    });
  };
  const all = ['#/chat/c0', '#/agents', '#/diary', '#/settings', '#/make'];
  for (const theme of ['dark', 'light']) look(`390-${theme}`, { prefs: { theme }, colorScheme: theme }, { hashes: all });
  look('390-softdark', { prefs: { theme: 'dark', appearance: { trueBlack: false } } }, { hashes: ['#/chat/c0', '#/settings'] });
  for (const w of [320, 360, 430]) look(String(w), { w, h: w === 320 ? 568 : 800 }, { hashes: all });
  look('side-568', { w: 568, h: 320 }, { hashes: all });
  look('text-200', { script: () => document.addEventListener('DOMContentLoaded', () => { document.documentElement.style.fontSize = '200%'; }) }, { hashes: ['#/chat/c0', '#/agents', '#/settings'] });
  for (const l of langs) look(`lang-${l}`, { w: 320, h: 640, locale: l }, { hashes: ['#/agents', '#/chat/c0', '#/settings'], shots: l === 'de-DE' || l === 'fr-FR' });
  await Promise.all(Array.from({ length: 4 }, async () => { for (let job = jobs.shift(); job; job = jobs.shift()) { try { await job(); } catch (e) { check(false, `looks: ${String(e.message).slice(0, 300)}`); } } }));
  // Right to left: the menu is on the right and comes in with a swipe to the left.
  const rtl = await open(browser, '#/chat/c0', { rtl: true });
  await finger(rtl.cdp, line(330, 420, 130, 420, 20));
  let s = await settled(rtl.p, true);
  check(s.open && near(s.x, -s.w), `right to left: a swipe to the left brings it in from the right (${s.x} of ${s.w})`);
  await shot(rtl.p, 'rtl-menu'); await rtl.ctx.close();
  // Reduced motion: at once, and still under the finger.
  const calm = await open(browser, '#/chat/c0', { reducedMotion: 'reduce' });
  await button(calm.p).tap();
  const first = await calm.p.evaluate(() => new Promise((r) => requestAnimationFrame(() => r(new DOMMatrix(getComputedStyle(document.querySelector('.phone-page')).transform).m41))));
  s = await state(calm.p);
  check(near(first, s.w), `reduced motion: it is there at once (${first} of ${s.w})`);
  await calm.ctx.close();
  // A computer showing the phone layout, with a mouse.
  const pc = await open(browser, '#/chat/c0', { w: 1280, h: 800, isMobile: false, hasTouch: false, deviceScaleFactor: 1, script: () => localStorage.setItem('noevia-layout-mode', 'mobile') });
  await button(pc.p).click(); s = await settled(pc.p, true);
  check(s.open && s.w > 200, 'a computer with the phone layout: a click opens the menu');
  await shot(pc.p, 'forced-1280-menu'); await pc.p.mouse.click(800, 300); s = await settled(pc.p, false); check(!s.open, 'and a click on the page closes it'); await pc.ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_ASSISTANTS: '1', QA_WORKSPACES: 'hermes,novies-place' }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    const parts = { swipes, others, hands, nothingLost, settingsTab, looks };
    // Each part has its own page; the ones that time a finger run first and alone, the rest side by side.
    const one = async ([name, run]) => {
      if (process.env.QA_ONLY && !process.env.QA_ONLY.split(',').includes(name)) return;
      try { await run(browser); } catch (e) { failed++; console.log(`FAIL: ${name}: ${String((e && e.message) || e).slice(0, 400)}`); }
    };
    const all = Object.entries(parts);
    await one(all[0]);
    await Promise.all(all.slice(1).map(one));
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-phone-menus: all checks passed');
  process.exit(failed ? 1 : 0);
})();
