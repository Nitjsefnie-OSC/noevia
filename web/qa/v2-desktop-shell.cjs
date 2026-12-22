#!/usr/bin/env node
// The desktop frame from the approved mockup, measured in a real browser against the built app and the synthetic stub: one 48px strip with the modes in the exact
// middle, a 260px sidebar whose first row is Search and collapse, and the page head, messages and writing box on one centred 720px column, the box 24px above the
// bottom edge. Also: hit areas, a long history with Archived chats always in view, keyboard focus never behind it, right-to-left, a phone without any of it.
//   npm run build && QA_SHOTS=<dir> node qa/v2-desktop-shell.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const PORT = 31987;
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
  const strip = await rect(p, '.mode-header'); const sw = await rect(p, '.mode-switch'); const side = await rect(p, '.side'); const main = await rect(p, 'main');
  check(strip.w === width && near(strip.h, 48), `${tag}: one 48px strip across the window (${strip.w}x${strip.h})`);
  check(near(sw.x + sw.w / 2, width / 2), `${tag}: the modes are in the exact middle (${sw.x + sw.w / 2} of ${width / 2})`);
  const engine = await rect(p, '[data-engine-entry]');
  check(engine.y < 48 && (opts.rtl ? engine.x < width / 4 : engine.r > width * 0.75), `${tag}: Engine is at the end of the strip`);
  if (width >= 1024 && !opts.collapsed) check(near(side.w, 260), `${tag}: the sidebar is 260px (${side.w})`);
  const box = await rect(p, '.composer'); const ans = await rect(p, '.msg-a'); const title = await rect(p, '.top .title'); const by = await rect(p, '.thread');
  check(near(box.x, ans.x) && near(box.w, ans.w) && near(opts.rtl ? title.r : title.x, opts.rtl ? ans.r : ans.x), `${tag}: name, messages and writing box share one column (${title.x.toFixed(0)}/${ans.x}/${box.x}, ${ans.w} wide)`);
  check(ans.w <= 720.5 && (main.w < 784 || near(ans.w, 720)), `${tag}: the column is 720px where it fits (${ans.w})`);
  check(near(box.x + box.w / 2, main.x + main.w / 2, 2) && by !== null, `${tag}: and centred in the page`);
  check(near(height - box.b, 24), `${tag}: the writing box is 24px above the bottom edge (${height - box.b})`);
  check(await p.locator('[data-brand-home]').count() === 1, `${tag}: one home link`);
  const small = await p.evaluate((min) => [...document.querySelectorAll('.mode-header :is(a, button), .side :is(button, a), .top button, .dock button')].filter((e) => {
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
  // Settings, collapse, and the page behind stays put.
  await p.locator('[aria-label="Collapse sidebar"]').click();
  await p.waitForTimeout(400);
  check(near((await rect(p, '.side')).w, 56), 'the sidebar collapses to its icons');
  await p.locator('[data-rail-settings]').click();
  await p.locator('[data-settings-modal]').waitFor({ state: 'visible', timeout: 8000 });
  check(true, 'Settings opens from the foot of the collapsed sidebar');
  await ctx.close();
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
  check(await p.locator('.mode-header, .side, .msg-by').count() === 0, 'phone: no strip, no sidebar, no sender row');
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
