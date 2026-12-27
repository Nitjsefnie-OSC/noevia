#!/usr/bin/env node
// Small things that broke on a real phone's width (live check, 24 Dec 2026), measured in the built app against the synthetic stub at 320, 375 and 390 px with a
// finger, and at 1280 with a mouse: the build in Settings > System, the periods under "Delete old chats automatically", rows of the search, Copy on a code block,
// the search field in Projects, two-factor sign-in, and the bar at the bottom of a low screen.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-widths.cjs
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
const COMMIT = '0123456789abcdef0123456789abcdef01234567';
const CHAT = { id: 'c1', title: 'Garden plan', preview: '', updatedAt: Date.now(), createdAt: 1 };
const HISTORY = [{ role: 'user', content: 'Show me the plan' }, { role: 'assistant', model: 'Synthetic-27B', content: 'Here it is.\n\n```js\nconst plan = ["seeds", "water"];\n```\n' }];

async function page(browser, base, { w, h = 800, touch = true, locale = 'en-GB' }, hash) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, reducedMotion: 'reduce', locale, ...(touch ? { isMobile: true, hasTouch: true, deviceScaleFactor: 2 } : {}) });
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  await ctx.route('**/version.json*', (r) => r.fulfill({ json: { version: COMMIT } }));
  await ctx.route('**/api/workspace', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { projects: [], freeChats: [CHAT] } }) : r.continue()));
  await ctx.route('**/api/chats/*/history', (r) => r.fulfill({ json: r.request().method() === 'GET' ? { history: HISTORY, revision: 'r1' } : { ok: true, revision: 'r2' } }));
  await ctx.route('**/api/auth/mfa', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { enabled: false, recoveryRemaining: 0 } }) : r.continue()));
  const p = await ctx.newPage();
  await p.goto(`${base}/ui-v2.html${hash}`);
  await p.locator('main').waitFor({ timeout: 20000 });
  await p.waitForTimeout(800);
  return p;
}
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };
/** The box of an element and of the words in it. */
const box = (loc) => loc.evaluate((el) => { const r = el.getBoundingClientRect(); const range = document.createRange(); range.selectNodeContents(el); const t = range.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height, right: r.right, tw: t.width, th: t.height, tl: t.left, tr: t.right }; });
const n = (v) => Math.round(v);

async function system(browser, base, w) {
  const p = await page(browser, base, { w }, '#/settings/about');
  const code = p.locator('[data-about-served]');
  await code.waitFor();
  await p.waitForFunction(() => document.querySelector('[data-about-served]').textContent !== '…');
  await code.scrollIntoViewIfNeeded();
  const row = await code.evaluate((el) => { const r = el.parentElement.getBoundingClientRect(); const words = el.parentElement.firstElementChild.getBoundingClientRect(); const c = el.getBoundingClientRect(); return { h: r.height, words: words.width, right: c.right, edge: r.right }; });
  check(row.words >= 140 && row.h <= 140 && row.right <= row.edge, `${w} System: the words have ${n(row.words)} px, the row is ${n(row.h)} px tall, the build ends inside it`);
  const own = await p.locator('[data-about-build]').evaluate((el, id) => { el.textContent = id.slice(0, 9); const r = el.parentElement.getBoundingClientRect(); return { h: r.height, words: el.parentElement.firstElementChild.getBoundingClientRect().width, right: el.getBoundingClientRect().right, edge: r.right }; }, COMMIT);
  check(own.words >= 140 && own.h <= 140 && own.right <= own.edge, `${w} System, this page's build: the words have ${n(own.words)} px, the row is ${n(own.h)} px tall`);
  await shot(p, `${w}-system`);
  await p.context().close();
}

async function periods(browser, base, w, locale) {
  const p = await page(browser, base, { w, h: 700, locale }, '#/settings/your-data');
  const group = p.locator('[role="radiogroup"]').filter({ has: p.locator('[role="radio"]:nth-child(4)') }).first();
  await group.waitFor({ timeout: 10000 });
  await group.scrollIntoViewIfNeeded();
  const track = await box(group);
  const all = await Promise.all((await group.locator('[role="radio"]').all()).map(box));
  const apart = all.every((a, i) => all.every((b, j) => i >= j || a.tr <= b.tl || b.tr <= a.tl || a.y + a.h <= b.y || b.y + b.h <= a.y));
  check(all.length >= 4 && apart, `${w} ${locale} periods: ${all.length} labels, none on another`);
  check(all.every((a) => a.tw <= a.w + 0.5 && a.right <= track.right + 0.5), `${w} ${locale} periods: each label fits its button and the track (${all.map((a) => `${n(a.tw)}/${n(a.w)}`).join(' ')})`);
  check(all.every((a) => a.h >= 44), `${w} ${locale} periods: 44 px tall (${all.map((a) => n(a.h)).join(' ')})`);
  await shot(p, `${w}-${locale}-periods`);
  await p.context().close();
}

async function twoFactor(browser, base, w) {
  const p = await page(browser, base, { w }, '#/settings/account');
  const button = p.getByRole('button', { name: /^Set up two-factor/ }).first();
  await button.waitFor({ timeout: 10000 });
  await button.scrollIntoViewIfNeeded();
  const words = await box(button.locator('xpath=..').locator('> span').first());
  const b = await box(button);
  const apart = words.tr <= b.x || words.y + words.h <= b.y;
  check(apart && words.w >= 140 && b.right <= w, `${w} two-factor: the sentence has ${n(words.w)} px and does not touch its button`);
  await shot(p, `${w}-two-factor`);
  await p.context().close();
}

async function keepChats(browser, base) {
  const p = await page(browser, base, { w: 1280, touch: false }, '#/settings/your-data');
  const period = p.getByRole('radio', { name: 'After 30 days' });
  await period.waitFor({ timeout: 10000 });
  for (const how of ['Escape', 'Keep my chats']) {
    await period.focus();
    await p.keyboard.press('Space');
    const ask = p.getByRole('alertdialog');
    await ask.waitFor();
    await p.waitForTimeout(300);
    if (how === 'Escape') await p.keyboard.press('Escape'); else { await ask.getByRole('button', { name: how }).focus(); await p.keyboard.press('Enter'); }
    await ask.waitFor({ state: 'detached' });
    await p.waitForTimeout(400);
    const now = await p.evaluate(() => document.activeElement === document.body ? 'BODY' : document.activeElement.textContent.trim());
    check(now === 'Never', `1280 periods, ${how}: the focus is on the choice that stays (${now})`);
  }
  await p.context().close();
}

async function search(browser, base, size) {
  const p = await page(browser, base, size, '#/chat');
  await p.keyboard.press('Control+k');
  if (!(await p.locator('.palette-row').first().waitFor({ timeout: 3000 }).then(() => true, () => false))) {
    await p.locator('main [data-menu-button]').tap(); await p.waitForTimeout(500);
    await p.locator('[data-phone-menu] [data-rail-search]').tap();
    await p.locator('.palette-row').first().waitFor({ timeout: 5000 });
  }
  const hs = await p.locator('.palette-row').evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
  if (size.touch === false) check(hs.every((h) => h <= 36), `${size.w} mouse, search: the rows stay ${n(Math.max(...hs))} px`);
  else check(hs.length > 1 && hs.every((h) => h >= 44), `${size.w} search: ${hs.length} rows, the lowest ${n(Math.min(...hs))} px`);
  await shot(p, `${size.w}-search`);
  await p.context().close();
}

async function code(browser, base, size) {
  const p = await page(browser, base, size, '#/chat/c1');
  const copy = p.locator('.md-code-bar button').first();
  await copy.waitFor({ timeout: 10000 });
  await copy.scrollIntoViewIfNeeded();
  const b = await box(copy);
  const bar = await box(p.locator('.md-code-bar').first());
  if (size.touch === false) check(n(b.h) === 28 && n(bar.h) === 36, `${size.w} mouse, code: Copy ${n(b.h)} px, its bar ${n(bar.h)} px, as before`);
  else {
    const hit = await p.evaluate(([x, y]) => [-20, 20].every((d) => !!document.elementFromPoint(x, y + d)?.closest('.md-code-bar button')), [b.x + b.w / 2, b.y + b.h / 2]);
    check(b.h >= 44 && b.w >= 44 && hit, `${size.w} code: Copy is ${n(b.w)} x ${n(b.h)} px, and 20 px above and below its middle still press it (bar ${n(bar.h)})`);
  }
  await shot(p, `${size.w}-code`);
  await p.context().close();
}

async function projects(browser, base, w) {
  const p = await page(browser, base, { w }, '#/projects');
  const input = p.locator('main input[placeholder="Search projects"]');
  await input.waitFor();
  const fits = await input.evaluate((el) => { const c = document.createElement('canvas').getContext('2d'); const s = getComputedStyle(el); c.font = `${s.fontWeight} ${s.fontSize} ${s.fontFamily}`; return { need: c.measureText(el.placeholder).width, has: el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) }; });
  check(fits.has >= fits.need, `${w} Projects: the search field shows its words (${n(fits.need)} of ${n(fits.has)} px)`);
  check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), `${w} Projects: nothing sticks out`);
  await shot(p, `${w}-projects`);
  await p.context().close();
}

async function low(browser, base, w, h) {
  const p = await page(browser, base, { w, h }, '#/chat');
  const nav = p.locator('nav[data-phone-tabs]');
  await nav.waitFor();
  // Only what is seen counts as the label: a tab also holds words for a screen reader, which have no place on the page.
  const label = (b) => b.evaluate((el) => { const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT); let tl = Infinity, tr = -Infinity; for (let t = walk.nextNode(); t; t = walk.nextNode()) { if (!t.data.trim() || t.parentElement.closest('.sr-only')) continue; const r = document.createRange(); r.selectNodeContents(t); const b = r.getBoundingClientRect(); tl = Math.min(tl, b.left); tr = Math.max(tr, b.right); } return { tl, tr }; });
  const tabs = await Promise.all((await nav.locator('button').all()).map(async (b) => ({ ...(await box(b)), ...(await label(b)), name: (await b.innerText()).trim().split('\n')[0] })));
  const fit = tabs.every((t) => t.x >= -0.5 && t.right <= w + 0.5 && t.tl >= t.x - 0.5 && t.tr <= t.right + 0.5 && t.tr > t.tl);
  check(tabs.length === 5 && fit, `${w}x${h} bar: ${tabs.map((t) => t.name).join(' · ')} all inside (last ends at ${n(tabs.at(-1).right)})`);
  check(tabs.every((t) => t.h >= 44 && t.w >= 44) && await nav.evaluate((el) => el.scrollHeight <= el.clientHeight), `${w}x${h} bar: 44 px each, nothing taller than the bar`);
  await shot(p, `${w}x${h}-bar`);
  await p.context().close();
}

(async () => {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' }, stdio: ['ignore', 'ignore', 'inherit'] });
  let browser;
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    const mouse = { w: 1280, touch: false };
    const jobs = [
      ...[320, 375, 390].map((w) => ['system', () => system(browser, base, w)]),
      ...[[320, 'en-GB'], [320, 'de-DE'], [390, 'en-GB']].map(([w, l]) => ['periods', () => periods(browser, base, w, l)]),
      ...[{ w: 320 }, { w: 390 }, mouse].flatMap((s) => [['search', () => search(browser, base, s)], ['code', () => code(browser, base, s)]]),
      ...[320, 390].map((w) => ['two-factor', () => twoFactor(browser, base, w)]),
      ['periods by keyboard', () => keepChats(browser, base)],
      ...[320, 360, 390].map((w) => ['projects', () => projects(browser, base, w)]),
      ...[[320, 450], [360, 360], [390, 450], [640, 360]].map(([w, h]) => ['low', () => low(browser, base, w, h)]),
    ];
    await Promise.all(Array.from({ length: 4 }, async () => { for (let job = jobs.shift(); job; job = jobs.shift()) { try { await job[1](); } catch (e) { check(false, `${job[0]}: ${String((e && e.message) || e).slice(0, 300)}`); } } }));
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-phone-widths: all checks passed');
  process.exit(failed ? 1 : 0);
})();
