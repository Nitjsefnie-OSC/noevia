#!/usr/bin/env node
// The desktop frame from the approved mockup, measured in a real browser against the built app and the synthetic stub: one slim 66px menu that is
// always there, a 260px second menu that slides out beside it and pushes the page aside, and the page head, messages and writing box on one centred 720px column, the
// box 24px above the bottom edge. Also: the second menu opens, closes, remembers, and can be turned round half way; hit areas, a long history with Archived chats always in view, keyboard focus never behind it, right-to-left, a phone without any of it.
//   npm run build && QA_SHOTS=<dir> node qa/v2-desktop-shell.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const PORT = takePort();
const BASE = `http://127.0.0.1:${PORT}`;
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const near = (a, b, by = 1) => Math.abs(a - b) <= by;

const now = Date.now();
const chat = (id, title, days, extra = {}) => ({ id, title, preview: '', updatedAt: now - days * 86400000, createdAt: 1, ...extra });
const CHATS = [chat('c0', 'Before the train', 0), chat('gone', 'An old list', 90, { archived: true }), ...Array.from({ length: 160 }, (_, i) => chat(`c${i + 1}`, `Notes from the allotment ${i + 1}`, i + 1))];
const HISTORY = Array.from({ length: 8 }, () => [{ role: 'user', content: 'Can we fit in the market and a late breakfast?' }, { role: 'assistant', model: 'Synthetic-27B', content: 'Yes. Start at the flower stalls.\n\n- Browse the market\n- Eggs and coffee\n\nYou will be at the platform by 11:30.' }]).flat();

async function open(browser, opts, hash, { rtl = false, prefs = {} } = {}) {
  const ctx = await browser.newContext({ colorScheme: 'dark', ...opts });
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  await ctx.route('**/api/workspace', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { projects: [], freeChats: CHATS } }) : r.continue()));
  await ctx.route('**/api/chats/*/history', (r) => r.fulfill({ json: r.request().method() === 'GET' ? { history: HISTORY, revision: 'r1' } : { ok: true, revision: 'r2' } }));
  await ctx.addInitScript(([dir, saved]) => {
    for (const k of Object.keys(saved)) localStorage.setItem(`noevia.v2.${k}`, JSON.stringify(saved[k]));
    if (dir) document.addEventListener('DOMContentLoaded', () => { document.documentElement.dir = 'rtl'; });
  }, [rtl, prefs]);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${BASE}/ui-v2.html${hash}`);
  await p.locator('.composer, main h1, header.top').first().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(700);
  return { ctx, p, errors };
}
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `desktop-shell-${name}.png`) }); } };
const rect = (p, sel) => p.evaluate((s) => { const e = document.querySelector(s); if (!e) return null; const b = e.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, r: b.right, b: b.bottom }; }, sel);

async function frame(browser, width, height, opts = {}) {
  const tag = `${width}${opts.name || ''}`;
  const { ctx, p, errors } = await open(browser, { viewport: { width, height }, ...opts.ctx }, '#/chat/c0', opts);
  await p.locator('.msg-a').first().waitFor({ state: 'visible', timeout: 15000 });
  const slim = await rect(p, '.slim-menu'); const side = await rect(p, '.side'); const main = await rect(p, 'main');
  const out = width >= 1024 && !opts.collapsed;
  check(near(slim.w, 66) && near(slim.h, height) && near(opts.rtl ? slim.r : slim.x, opts.rtl ? width : 0), `${tag}: the slim menu is 66px, the whole height, at the start (${slim.w}x${slim.h} at ${slim.x})`);
  const taken = opts.rtl ? width - main.r : main.x;
  check(near(taken, out ? 326 : 66), `${tag}: the page starts beside the ${out ? 'second' : 'slim'} menu (${taken})`);
  if (out) check(near(side.w, 260) && near(opts.rtl ? side.r : side.x, opts.rtl ? width - 66 : 66), `${tag}: the second menu is 260px, right beside it (${side.w} at ${side.x})`);
  else check(await p.locator('.second-menu').evaluate((e) => e.inert && getComputedStyle(e).visibility === 'hidden'), `${tag}: the second menu is away, and out of the tab order`);
  check(await p.locator('.mode-header, .mode-switch, [data-workspace-bar]').count() === 0, `${tag}: no strip across the top`);
  check(await p.locator('.slim-menu [data-engine-light]').count() === 1, `${tag}: the engine's light sits on Settings`);
  const cut = await p.evaluate(() => [...document.querySelectorAll('.slim-item > span:not(.sr-only, .slim-badge, .slim-dot)')].filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent));
  check(cut.length === 0, `${tag}: every word in the slim menu fits (${cut.join(', ') || 'all'})`);
  const box = await rect(p, '.composer'); const ans = await rect(p, '.msg-a'); const title = await rect(p, '.top .title'); const by = await rect(p, '.thread');
  check(near(box.x, ans.x) && near(box.w, ans.w) && near(opts.rtl ? title.r : title.x, opts.rtl ? ans.r : ans.x), `${tag}: name, messages and writing box share one column (${title.x.toFixed(0)}/${ans.x}/${box.x}, ${ans.w} wide)`);
  check(ans.w <= 720.5 && (main.w < 784 || near(ans.w, 720)), `${tag}: the column is 720px where it fits (${ans.w})`);
  check(near(box.x + box.w / 2, main.x + main.w / 2, 2) && by !== null, `${tag}: and centred in the page`);
  check(near(height - box.b, 24), `${tag}: the writing box is 24px above the bottom edge (${height - box.b})`);
  const small = await p.evaluate((min) => [...document.querySelectorAll('.slim-menu a, .second-menu[data-open] :is(button, a), .top button, .dock button')].filter((e) => {
    if (e.matches('[data-row-menu]') || getComputedStyle(e).visibility === 'hidden') return false; // grows to full size under the pointer: checked below
    const host = e.closest('[data-chat-row]') || e; const b = host.getBoundingClientRect(); return b.width > 0 && (e.getBoundingClientRect().width < min - 0.5 || b.height < min - 0.5);
  }).map((e) => `${(e.getAttribute('aria-label') || e.textContent).trim().slice(0, 30)} ${Math.round(e.getBoundingClientRect().width)}x${Math.round(e.getBoundingClientRect().height)}`), opts.touch ? 44 : 36);
  check(small.length === 0, `${tag}: every control in the frame is at least ${opts.touch ? 44 : 36}px (${small.slice(0, 6).join(', ') || 'all'})`);
  check(!(await p.evaluate(() => document.documentElement.scrollWidth > innerWidth)), `${tag}: nothing scrolls sideways`);
  check(errors.length === 0, `${tag}: no page errors (${errors.join(' | ') || 'none'})`);
  await shot(p, tag);
  await ctx.close();
}

async function history(browser) {
  const { ctx, p } = await open(browser, { viewport: { width: 1440, height: 900 } }, '#/chat/c0');
  const archive = p.locator('.side-archive');
  const at = async () => { const a = await rect(p, '.side-archive'); const s = await rect(p, '.side-scroll'); return near(a.b, s.b, 1.5); };
  check(await archive.isVisible() && await at(), 'a long history: Archived chats is at the foot of the sidebar');
  await p.locator('.side-scroll').evaluate((e) => { e.scrollTop = 1500; });
  await p.waitForTimeout(300);
  check(await at(), 'and stays there while the list scrolls');
  const mounted = await p.locator('[data-chat-row]').count();
  check(mounted < 80, `the list is still virtualized (${mounted} of 161 rows)`);
  // Arrow keys down the list: the focused row is never behind the Archived chats row or the sticky heading.
  await p.locator('.side-scroll').evaluate((e) => { e.scrollTop = 0; });
  await p.waitForTimeout(200);
  await p.locator('[data-chat-row="c0"] a').focus();
  const hidden = [];
  for (let i = 0; i < 40; i++) {
    await p.keyboard.press(i < 28 ? 'ArrowDown' : 'ArrowUp');
    await p.waitForTimeout(40);
    const ok = await p.evaluate(() => { const row = document.activeElement.closest('[data-chat-row]'); if (!row) return 'focus left the list'; const r = row.getBoundingClientRect(); const a = document.querySelector('.side-archive').getBoundingClientRect(); const s = document.querySelector('.side-scroll').getBoundingClientRect(); return r.bottom <= a.top + 1 && r.top >= s.top - 1 ? '' : row.dataset.chatRow; });
    if (ok) hidden.push(ok);
  }
  check(hidden.length === 0, `40 arrow presses: the focused chat is always in view (${hidden.join(', ') || 'always'})`);
  // The row's menu takes the place of its age, at full size.
  const row = p.locator('[data-chat-row="c3"]');
  await p.locator('.side-scroll').evaluate((e) => { e.scrollTop = 0; });
  await p.waitForTimeout(200);
  await row.hover();
  await p.waitForTimeout(250);
  const m = await row.locator('[data-row-menu]').boundingBox();
  check(m.width >= 35.5 && m.height >= 35.5, `a chat's menu is ${Math.round(m.width)}x${Math.round(m.height)} under the pointer`);
  await row.locator('[data-row-menu]').click();
  check(await p.locator('[role="menuitem"]').count() >= 5, 'and opens');
  await p.keyboard.press('Escape');
  await ctx.close();
}

/** The second menu: every way in and out, what it remembers, and its motion. */
async function menu(browser) {
  const { ctx, p, errors } = await open(browser, { viewport: { width: 1440, height: 900 } }, '#/chat/c0');
  const entry = (m) => p.locator(`.slim-menu [data-mode="${m}"]`);
  const chat = entry('classic');
  const isOut = async () => (await chat.getAttribute('aria-expanded')) === 'true' && await p.locator('.second-menu[data-open]').count() === 1;
  const settle = () => p.waitForTimeout(650);
  const pageX = async () => (await rect(p, 'main')).x;
  check(await isOut(), 'menu: starts out');
  await chat.click(); await settle();
  check(!(await isOut()) && near(await pageX(), 66), 'menu: a click on the current entry puts it away');
  await chat.click(); await settle();
  check(await isOut() && near(await pageX(), 326), 'menu: and brings it back');
  await p.locator('.side-head button[aria-label="Collapse sidebar"]').click(); await settle();
  check(!(await isOut()) && await chat.evaluate((e) => e === document.activeElement), 'menu: its own button puts it away and the focus goes to the entry');
  await p.keyboard.press('Enter'); await settle();
  check(await isOut(), 'menu: Enter on the entry brings it back');
  await p.mouse.click((await rect(p, 'main')).r - 30, 300); await settle();
  check(!(await isOut()), 'menu: a click on the empty page puts it away');
  await chat.click(); await settle();
  await p.locator('textarea').click(); await settle();
  check(await isOut(), 'menu: a click in the writing box does not');
  await p.locator('.msg-a p').first().dblclick(); await settle();
  check(await isOut(), 'menu: selecting text does not');
  await p.emulateMedia({ media: 'print' });
  check(near((await rect(p, 'main')).x, 0), 'menu: on paper the page starts at the edge');
  await p.emulateMedia({ media: null });
  // Words on any page can be double clicked: nothing moves under the second click.
  const words = await open(browser, { viewport: { width: 1440, height: 900 } }, '#/agents');
  const word = words.p.locator('main', { hasText: 'Pelican' }).getByText(/^Pelican (expired|denied)$/).first();
  await word.waitFor({ state: 'visible', timeout: 15000 });
  await word.dblclick({ position: { x: 12, y: 8 } });
  await words.p.waitForTimeout(650);
  check(await words.p.evaluate(() => window.getSelection().toString().trim()) === 'Pelican' && await words.p.locator('.second-menu[data-open]').count() === 1, 'menu: a double click on a word in Agents selects it, and the menu stays');
  // By keyboard into Novie's Place: the focus goes to the entry, not nowhere.
  await words.p.locator('nav[data-rail-mode="agents"] button', { hasText: "Novie's Place" }).focus();
  await words.p.keyboard.press('Enter');
  await words.p.waitForTimeout(700);
  check(await words.p.evaluate(() => document.activeElement?.getAttribute('data-mode')) === 'agent', "menu: opening Novie's Place by keyboard keeps the focus");
  await words.ctx.close();
  // What it remembers: per entry, and across a reload.
  await p.evaluate(() => window.getSelection().removeAllRanges());
  await chat.click(); await settle();
  await entry('agent').click(); await settle();
  check((await entry('agent').getAttribute('aria-expanded')) === 'true', 'menu: Agents has its own, still out');
  await chat.click(); await settle();
  check(!(await isOut()), 'menu: back in Chat it is away, as it was left');
  await p.reload(); await p.locator('.slim-menu').waitFor({ state: 'visible' }); await settle();
  check(!(await isOut()), 'menu: and after a reload');
  await entry('make').click(); await settle();
  check(await p.locator('.second-menu').count() === 0 && near(await pageX(), 66), 'menu: Make has none');
  // Turned round half way the page glides back from where it is: no step between two frames is a jump.
  await chat.click(); await p.locator('.composer').waitFor({ state: 'visible' }); await settle();
  const jump = await p.evaluate(async () => {
    const link = document.querySelector('.slim-menu [data-mode="classic"]');
    const mid = () => { const r = document.querySelector('.composer').getBoundingClientRect(); return r.x + r.width / 2; };
    const seen = []; let on = true;
    const tick = () => { seen.push(mid()); if (on) requestAnimationFrame(tick); };
    requestAnimationFrame(tick);
    link.click(); await new Promise((r) => setTimeout(r, 150));
    link.click(); await new Promise((r) => setTimeout(r, 700));
    on = false;
    return Math.max(...seen.slice(1).map((v, i) => Math.abs(v - seen[i])));
  });
  check(jump < 90, `menu: turned round half way, the page glides back (largest step ${jump.toFixed(0)}px of 130)`);
  // Settings, and the engine from there and by its shortcut.
  await entry('settings').click();
  await p.locator('[data-settings-modal]').waitFor({ state: 'visible', timeout: 8000 });
  check(true, 'menu: Settings opens from its foot');
  const drawer = p.locator('[data-engine-drawer]');
  await p.locator('[data-settings-engine]').click();
  await drawer.waitFor({ state: 'visible', timeout: 10000 }).catch(() => {});
  check(await drawer.isVisible() && await p.locator('[data-settings-modal]').count() === 0, 'menu: Engine opens from the Settings window, which closes');
  await p.locator('[data-engine-drawer-close]').click(); await settle();
  await p.keyboard.press('Control+Shift+E');
  await drawer.waitFor({ state: 'visible', timeout: 10000 }).catch(() => {});
  check(await drawer.isVisible(), 'menu: and by its shortcut');
  check(errors.length === 0, `menu: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
  const still = await open(browser, { viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' }, '#/chat/c0');
  await still.p.locator('.slim-menu [data-mode="classic"]').click();
  await still.p.waitForTimeout(60);
  check(near((await rect(still.p, 'main')).x, 66) && await still.p.evaluate(() => document.querySelector('main').getAnimations().length === 0), 'menu: with reduced motion nothing glides');
  await still.ctx.close();
}

async function empty(browser) {
  const { ctx, p } = await open(browser, { viewport: { width: 1440, height: 900 } }, '#/chat');
  const before = await rect(p, '.composer');
  check(near(900 - before.b, 24) && near(before.w, 720), `new chat: the writing box is already in its place (${900 - before.b}px up, ${before.w} wide)`);
  check(await p.locator('.suggest button').count() >= 3, 'the starters are above it');
  await p.locator('textarea').fill('A first message');
  await p.keyboard.press('Enter');
  await p.locator('.msg-u').first().waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(500);
  const after = await rect(p, '.composer');
  check(near(after.x, before.x) && near(after.b, before.b), 'and does not move when the first message is sent');
  await shot(p, 'first-message');
  await ctx.close();
}

async function inspector(browser) {
  const { ctx, p } = await open(browser, { viewport: { width: 1440, height: 900 } }, '#/agents/tasks');
  const button = p.locator('header.top button[aria-expanded]');
  await button.waitFor({ state: 'visible', timeout: 10000 });
  const was = await button.getAttribute('aria-expanded');
  for (const step of ['once', 'twice']) {
    await button.click();
    await p.waitForTimeout(400);
    check(await button.evaluate((e) => e === document.activeElement), `Agents: the panel button keeps the focus (${step})`);
  }
  check(await button.getAttribute('aria-expanded') === was, 'and the panel is back as it was');
  await ctx.close();
}

async function phone(browser) {
  const { ctx, p } = await open(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, deviceScaleFactor: 2 }, '#/chat/c0');
  check(await p.locator('.slim-menu, .second-menu, .side, .msg-by').count() === 0, 'phone: neither menu, no sender row');
  check(near((await rect(p, '.top')).h, 48) && await p.locator('.top [data-engine-entry]').count() === 1, 'phone: its own 48px bar with the engine in it');
  await ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,novies-place' }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const [w, h] of [[1024, 760], [1280, 720], [1440, 900], [1920, 1080]]) await frame(browser, w, h);
    await frame(browser, 1440, 900, { name: '-collapsed', collapsed: true, prefs: { railCollapsed: true } });
    await frame(browser, 1440, 900, { name: '-light', prefs: { theme: 'light' } });
    await frame(browser, 1280, 800, { name: '-rtl', rtl: true });
    for (const [w, h] of [[768, 1024], [820, 1180]]) await frame(browser, w, h, { name: '-touch', touch: true, ctx: { hasTouch: true, isMobile: true } });
    await history(browser);
    await menu(browser);
    await empty(browser);
    await inspector(browser);
    await phone(browser);
  } catch (e) {
    failed++;
    console.log(`FAIL: ${String((e && e.stack) || e)}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
