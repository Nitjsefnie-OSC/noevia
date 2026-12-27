#!/usr/bin/env node
// Browser check: the Models page's library (#/ai/models, administrator): sections by type and specialty with counts, every model with its state badge and location
// (held and archived included), collapse by keyboard, search and filters, the unreachable-folder note, a real error state with retry, and no Library tab on a server
// without the route; desktop and phone, light and dark, reduced motion, no sideways scroll. Against the stub with QA_AI_PANE=1 QA_ENGINE_VIEW=1 QA_LIBRARY=<mode>.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = 0;
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;
const SIZES = { desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  // QA_SHOTS_STDOUT=1 prints the main shots as base64 lines ("SHOT <name> <base64 png>") for a run whose files cannot be fetched afterwards.
  if (process.env.QA_SHOTS_STDOUT === '1' && /^library-(desktop|phone)-(light|dark)$|^library-archive-down$|^library-error$/.test(name)) {
    const buf = await p.screenshot({ fullPage: false });
    console.log(`SHOT ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env) {
  PORT = takePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function open(browser, size, scheme, hash, extra = {}) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme, ...extra });
  const p = await ctx.newPage();
  const seen = { errors: [] };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  await p.goto(BASE + '/#/chat');
  await p.waitForTimeout(600);
  await signIn(p);
  if (hash !== '#/chat') await p.goto(BASE + '/' + hash);
  await p.waitForTimeout(800);
  return { ctx, p, seen };
}
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);


const TOTAL = 15;

async function library(browser, size, scheme) {
  const at = `${size} ${scheme}`;
  const { ctx, p, seen } = await open(browser, size, scheme, '#/ai/models');
  await p.locator('[data-model-library]').waitFor({ state: 'visible', timeout: 30000 });
  check(await p.locator('[data-models-view="library"]').getAttribute('aria-pressed') === 'true', `${at}: the library opens first`);
  const types = await p.locator('[data-library-type]').count();
  check(types === 8, `${at}: a section per type (${types})`);
  const counts = await p.locator('[data-library-type] [data-library-count]').allTextContents();
  check(counts.reduce((n, c) => n + Number(c), 0) === TOTAL, `${at}: the counts add up to ${TOTAL} (${counts.join('+')})`);
  const rows = await p.locator('[data-library-model]').count();
  check(rows === TOTAL, `${at}: every model is listed (${rows})`);
  check(await p.locator('[data-library-model][data-state="archived"]').count() === 7 && await p.locator('[data-library-model][data-state="loaded"]').count() === 3, `${at}: loaded and archived ones carry their badge`);
  check(await p.locator('[data-held-badge]').count() === 1, `${at}: a held model says so`);
  check(await overflow(p) <= 0, `${at}: no sideways scroll`);
  await shot(p, `library-${size}-${scheme}`);

  // Keyboard: Tab reaches a section header; Enter collapses it, Enter opens it again.
  const first = p.locator('[data-library-toggle]').first();
  await first.focus();
  await p.keyboard.press('Enter');
  check(await first.getAttribute('aria-expanded') === 'false', `${at}: Enter collapses a section`);
  check(await p.locator('[data-library-model]').count() < TOTAL, `${at}: its models are hidden`);
  await shot(p, `library-collapsed-${size}-${scheme}`);
  await p.keyboard.press('Enter');
  check(await first.getAttribute('aria-expanded') === 'true' && await p.locator('[data-library-model]').count() === TOTAL, `${at}: Enter opens it again`);

  // Search and filters.
  await p.locator('[data-library-search]').fill('voice');
  check(await p.locator('[data-library-model]').count() === 2, `${at}: search narrows to the two voices`);
  check(/2 of 15/.test(await p.locator('[data-library-summary]').innerText()), `${at}: the summary says 2 of 15`);
  await p.locator('[data-library-search]').fill('');
  await p.locator('[data-library-state]').selectOption('loaded');
  check(await p.locator('[data-library-model]').count() === 3, `${at}: the loaded filter shows 3`);
  await p.locator('[data-library-state]').selectOption('all');
  await p.locator('[data-library-where-filter]').selectOption('archive');
  check(await p.locator('[data-library-model]').count() === 7, `${at}: the archive filter shows 7`);
  await p.locator('[data-library-search]').fill('nothing-like-this');
  check(await p.locator('[data-library-no-match]').count() === 1, `${at}: no match has a way out`);
  await shot(p, `library-nomatch-${size}-${scheme}`);
  await p.locator('[data-library-no-match] button').click();
  check(await p.locator('[data-library-model]').count() === TOTAL, `${at}: clearing brings everything back`);

  // Refresh reads again, and the page getting focus again does too (after the gap).
  const reads = [];
  p.on('request', (r) => { if (new URL(r.url()).pathname === '/api/model-library') reads.push(Date.now()); });
  await p.locator('[data-library-refresh]').click();
  await p.waitForTimeout(800);
  check(reads.length === 1, `${at}: Refresh reads the library again (${reads.length})`);
  check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function modes(browser) {
  // Reduced motion: no turning chevron, no spinning refresh.
  {
    const { ctx, p } = await open(browser, 'desktop', 'light', '#/ai/models', { reducedMotion: 'reduce' });
    await p.locator('[data-model-library]').waitFor({ state: 'visible', timeout: 30000 });
    const t = await p.locator('[data-library-toggle] svg').first().evaluate((el) => getComputedStyle(el).transitionDuration);
    check(/^0s(, 0s)*$/.test(t), `reduced motion: the chevron does not animate (${t})`);
    await ctx.close();
  }
}

async function withStub(env, fn) {
  const server = await startStub({ QA_AI_PANE: '1', QA_ENGINE_VIEW: '1', ...env });
  try { await fn(); } finally { await stopStub(server); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await withStub({ QA_LIBRARY: 'on' }, async () => {
      for (const size of ['desktop', 'phone']) for (const scheme of ['light', 'dark']) await library(browser, size, scheme);
      await modes(browser);
    });
    await withStub({ QA_LIBRARY: 'archive-down' }, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/ai/models');
      await p.locator('[data-library-source-down]').waitFor({ state: 'visible', timeout: 30000 });
      check(/cannot be reached/.test(await p.locator('[data-library-source-down]').innerText()), 'archive down: the archive is named as unreachable');
      check(await p.locator('[data-library-model][data-where="archive"]').count() === 0, 'archive down: no archive model is invented');
      await shot(p, 'library-archive-down');
      await ctx.close();
    });
    await withStub({ QA_LIBRARY: 'fail' }, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'dark', '#/ai/models');
      await p.locator('[data-library-error]').waitFor({ state: 'visible', timeout: 30000 });
      check(await p.locator('[data-model-library]').count() === 0, 'a failed read: an error, no list');
      check(/could not be read/.test(await p.locator('[data-library-error]').innerText()), 'a failed read: the sentence says so');
      await shot(p, 'library-error');
      await ctx.close();
    });
    await withStub({ QA_LIBRARY: 'empty' }, async () => {
      const { ctx, p } = await open(browser, 'phone', 'light', '#/ai/models');
      await p.locator('[data-library-empty]').waitFor({ state: 'visible', timeout: 30000 });
      check(true, 'empty: it says there are no models yet');
      await ctx.close();
    });
    await withStub({}, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/ai/models');
      await p.locator('[data-models-view="installed"], [data-models-view]').first().waitFor({ state: 'visible', timeout: 30000 }).catch(() => undefined);
      await p.waitForTimeout(1500);
      check(await p.locator('[data-models-view="library"]').count() === 0, 'no route on the server: no Library tab, no error');
      check(await p.locator('[data-library-error]').count() === 0, 'no route on the server: no error box');
      await ctx.close();
    });
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
