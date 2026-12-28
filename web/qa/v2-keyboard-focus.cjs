#!/usr/bin/env node
// The keyboard keeps its place, with the real Tab key against the built app and the synthetic stub, at 640 and 1280 px (live check, 24 Dec 2026): narrow sheets take the
// focus and hold it; the phone's menu goes round and Escape closes it; "Only active" keeps the focus; a deleted project hands it on.
//   npm run build && QA_SHOTS=<dir> node qa/v2-keyboard-focus.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const { takePort } = require('./ports.cjs');

const DAY = 86400000;
const now = Date.now();
const project = (id, name, days) => ({ id, name, goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: now - days * DAY });
const CHATS = [{ id: 'c1', title: 'Before the train', preview: '', pinned: true, updatedAt: now - 9 * DAY, createdAt: 1 }, { id: 'c2', title: 'Soup for six', preview: '', updatedAt: now - 60000, createdAt: 1 }];

async function page(browser, base, width, hash) {
  const ctx = await browser.newContext({ viewport: { width, height: 800 }, reducedMotion: 'reduce' });
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  const world = { projects: [project('p1', 'Alder', 1), project('p2', 'Birch', 2), project('p3', 'Cedar', 3)] };
  await ctx.route('**/api/workspace', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { projects: world.projects, freeChats: CHATS } }) : r.continue()));
  await ctx.route(/\/api\/projects\/p\d$/, (r) => { if (r.request().method() !== 'DELETE') return r.continue(); const id = r.request().url().split('/').pop(); world.projects = world.projects.filter((p) => p.id !== id); return r.fulfill({ json: { ok: true } }); });
  const p = await ctx.newPage();
  p.errors = [];
  p.on('pageerror', (e) => p.errors.push(e.message));
  await p.goto(`${base}/ui-v2.html${hash}`);
  await p.locator('main').waitFor({ timeout: 20000 });
  await p.waitForTimeout(900);
  return p;
}
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };
const where = (p) => p.evaluate(() => { const a = document.activeElement; return !a || a === document.body ? 'BODY' : (a.getAttribute('aria-label') || a.textContent || a.tagName).trim().slice(0, 60); });
const inSheet = (p) => p.evaluate(() => !!document.activeElement?.closest('[data-slot="drawer-content"]'));
const SHEET = '[data-slot="drawer-content"][data-state="open"]';
const press = async (p, locator, k) => { await locator.focus(); await p.keyboard.press(k); };

/** Opens a sheet from its button by keyboard; Tab and Shift+Tab stay in it; Escape gives the focus back. */
async function sheet(p, name, opener, back = true) {
  await opener.waitFor({ timeout: 15000 });
  await press(p, opener, 'Space');
  await p.locator(SHEET).waitFor({ timeout: 8000 });
  await p.waitForTimeout(500);
  check(await inSheet(p), `${name}: the focus is in the sheet (${await where(p)})`);
  await shot(p, `640-${name.replace(/\W+/g, '-')}`);
  const out = [];
  for (const k of [...Array(12).fill('Tab'), ...Array(16).fill('Shift+Tab')]) { await p.keyboard.press(k); if (!(await inSheet(p))) out.push(`${k}: ${await where(p)}`); }
  check(out.length === 0, `${name}: 12 Tab and 16 Shift+Tab stay in it ${out.slice(0, 4).join('; ')}`);
  await p.keyboard.press('Escape');
  await p.locator(SHEET).waitFor({ state: 'detached', timeout: 5000 }).catch(() => undefined);
  await p.waitForTimeout(300);
  check((await p.locator(SHEET).count()) === 0, `${name}: Escape closes it`);
  if (back) check(await opener.evaluate((el) => el === document.activeElement), `${name}: the focus is back on its button (${await where(p)})`);
}

async function narrow(browser, base) {
  let p = await page(browser, base, 640, '#/chat');
  await sheet(p, 'model', p.locator('main button[aria-label^="Model "]').first());
  await sheet(p, 'tools', p.locator('main [data-control="tools"]').first());

  const button = p.locator('main [data-menu-button]').first();
  const open = () => p.evaluate(() => !!document.querySelector('[role="dialog"][data-phone-menu]'));
  for (const k of ['Space', 'Enter']) {
    await press(p, button, k);
    await p.waitForTimeout(400);
    await p.keyboard.press('Shift+Tab');
    check((await where(p)) === 'Close menu', `menu (${k}): Shift+Tab goes to its last button (${await where(p)})`);
    await p.keyboard.press('Tab');
    const first = await where(p);
    check(first !== 'BODY' && first !== 'Close menu', `menu (${k}): Tab goes on to its first (${first})`);
    await p.keyboard.press('Shift+Tab');
    if (k === 'Space') await shot(p, '640-menu');
    await p.keyboard.press('Escape');
    await p.waitForTimeout(400);
    check(!(await open()) && await button.evaluate((el) => el === document.activeElement), `menu (${k}): Escape closes it and the focus is back on its button`);
  }
  // All the way round: every stop is in the menu.
  await press(p, button, 'Enter');
  await p.waitForTimeout(400);
  let left = 0;
  for (let i = 0; i < 40; i++) { await p.keyboard.press('Tab'); if (!(await p.evaluate(() => !!document.activeElement?.closest('[data-phone-menu]')))) left++; }
  check(left === 0, `menu: 40 times Tab never leaves it (${left})`);
  check(p.errors.length === 0, `640 chat: no page errors ${p.errors.join('; ')}`);
  await p.context().close();

  p = await page(browser, base, 640, '#/diary');
  await sheet(p, 'diary month', p.locator('.journal-month-button').first());
  await p.context().close();
  p = await page(browser, base, 640, '#/settings');
  await sheet(p, 'engine', p.locator('[data-phone-link="engine"]').first());
  await p.context().close();
}

async function removal(browser, base, width) {
  let p = await page(browser, base, width, '#/projects');
  const del = async (opener) => {
    await press(p, opener, 'Enter');
    await p.getByRole('menuitem', { name: /^Delete project/ }).focus();
    await p.keyboard.press('Enter');
    await p.getByRole('alertdialog').waitFor();
    await p.getByRole('alertdialog').getByRole('button', { name: 'Delete project' }).focus();
    await p.keyboard.press('Enter');
    await p.waitForTimeout(900);
  };
  await del(p.getByRole('button', { name: 'Birch actions' }));
  check((await where(p)) === 'Cedar actions', `${width}: Birch deleted, the focus is on the next card (${await where(p)})`);
  await shot(p, `${width}-project-deleted`);
  await del(p.getByRole('button', { name: 'Cedar actions' }));
  check((await where(p)) === 'Alder actions', `${width}: the last card deleted, the focus is on the one before (${await where(p)})`);
  await del(p.getByRole('button', { name: 'Alder actions' }));
  check(/New project/.test(await where(p)), `${width}: none left, the focus is on New project (${await where(p)})`);
  check(p.errors.length === 0, `${width} projects: no page errors ${p.errors.join('; ')}`);
  await p.context().close();
  p = await page(browser, base, width, '#/projects/p2');
  await del(p.getByRole('button', { name: 'Project actions' }));
  check(/New project/.test(await where(p)), `${width}: deleted from its own page, the focus is on New project (${await where(p)})`);
  await p.context().close();
}

async function wide(browser, base) {
  const p = await page(browser, base, 1280, '#/chat');
  const section = p.locator('[data-rail-section="chats"]');
  await section.locator('[data-chat-row="c1"]').waitFor();
  await press(p, section.locator('button[aria-pressed]'), 'Space');
  await p.waitForTimeout(300);
  check((await section.locator('[data-chat-row="c1"]').count()) === 0 && (await where(p)) === 'Show all chats', `1280: the filter is on and keeps the focus (${await where(p)})`);
  check(await p.evaluate(() => document.activeElement.matches(':focus-visible')), '1280: and it shows');
  await shot(p, '1280-filter');
  await p.keyboard.press('Space');
  await p.waitForTimeout(300);
  check((await section.locator('[data-chat-row="c1"]').count()) === 1 && (await where(p)) === 'Show only chats with activity', `1280: off again, still there (${await where(p)})`);
  check(p.errors.length === 0, `1280 chat: no page errors ${p.errors.join('; ')}`);
  await p.context().close();
}

(async () => {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: ['ignore', 'ignore', 'inherit'] });
  let browser;
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await Promise.all([['narrow', () => narrow(browser, base)], ['wide', () => wide(browser, base)], ['projects 640', () => removal(browser, base, 640)], ['projects 1280', () => removal(browser, base, 1280)]]
      .map(async ([name, run]) => { try { await run(); } catch (e) { check(false, `${name}: ${String((e && e.message) || e).slice(0, 400)}`); } }));
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-keyboard-focus: all checks passed');
  process.exit(failed ? 1 : 0);
})();
