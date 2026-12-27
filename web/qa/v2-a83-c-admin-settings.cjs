#!/usr/bin/env node
// Playwright browser suite + screenshots for A83 Piece C: Settings admin controls
// (10 embedding model, 11 search reranker, 12 Decision service, 15 allowed routing modes).
// Covers light, dark, true black, German locale, 1280 / 393 / 320 px, 44px touch targets,
// zero horizontal overflow, member isolation, and full interactive flows against v2-stub-server.cjs.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
let passed = 0;
const check = (ok, m) => {
  if (ok) passed++;
  else failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, username = 'qa-v2') {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 15000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
}

async function shot(target, name) {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, name);
  await target.screenshot({ path: file });
  console.log(`SHOT: ${name}`);
}

async function checkNoOverflow(p, tag) {
  const { sw, iw } = await p.evaluate(() => ({ sw: document.documentElement.scrollWidth, iw: window.innerWidth }));
  check(sw <= iw + 1, `${tag}: no sideways scrolling (scrollWidth=${sw} <= innerWidth=${iw})`);
}

async function checkTouchTargets(p, containerSel, tag) {
  const small = await p.evaluate((sel) => {
    const root = document.querySelector(sel);
    if (!root) return ['missing container'];
    const bad = [];
    for (const el of root.querySelectorAll('button, select, input[type="url"], input[type="number"]')) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 && r.height === 0) continue;
      if (el.getAttribute('role') === 'switch') {
        // Switch uses a pseudo-element touch expander; check its wrapping row height >= 44px.
        const row = el.closest('div');
        const rr = row ? row.getBoundingClientRect() : r;
        if (rr.height < 43.5) bad.push(`switch-row:${Math.round(rr.height)}px`);
      } else if (r.height < 43.5) {
        bad.push(`${el.tagName}:${(el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 24)}=${Math.round(r.height)}px`);
      }
    }
    return bad;
  }, containerSel);
  check(small.length === 0, `${tag}: touch targets >= 44px (${small.length ? small.join(', ') : 'all ok'})`);
}

async function openMobileEngine(p) {
  await p.goto(BASE + '/#/settings/accounts-ai#engine');
  await p.waitForTimeout(600);
  const toggle = p.locator('[data-section-toggle="engine"]');
  if (await toggle.count()) {
    const expanded = await toggle.getAttribute('aria-expanded');
    if (expanded !== 'true') { await toggle.click(); await p.waitForTimeout(500); }
  }
}

async function runMain(browser) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_A83C: '1', QA_ROUTING_ALLOWED: 'local,hybrid' },
    stdio: 'ignore',
  });
  try {
    await waitUp();

    // 1. Member sees NONE of 10, 11, 12, 15
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(BASE + '/');
      await signIn(p, 'qa-member');
      await p.goto(BASE + '/#/settings/engine');
      await p.waitForTimeout(800);
      check((await p.locator('[data-admin-embedding]').count()) === 0, 'member: no embedding admin');
      check((await p.locator('[data-admin-reranker]').count()) === 0, 'member: no reranker admin');
      check((await p.locator('[data-admin-decision]').count()) === 0, 'member: no decision admin');
      await p.goto(BASE + '/#/settings/privacy');
      await p.waitForTimeout(600);
      check((await p.locator('[data-admin-routing-allowed]').count()) === 0, 'member: no allowed routing modes');
      check(errors.length === 0, `member: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }

    // 2. Admin full interactive flow (dark 1280 + light + true black)
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(BASE + '/');
      await signIn(p, 'qa-v2');
      await p.goto(BASE + '/#/settings/engine');
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-reranker]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-decision]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-embedding]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);

      await checkNoOverflow(p, 'admin-engine-dark-1280');
      await checkTouchTargets(p, '[data-admin-embedding]', 'embedding-touch');
      await checkTouchTargets(p, '[data-admin-reranker]', 'reranker-touch');
      await checkTouchTargets(p, '[data-admin-decision]', 'decision-touch');
      await shot(p, 'a83c-engine-dark-1280.png');

      // True Black check: set true black attribute/theme via Appearance or localStorage and verify pure black bg stays black
      await p.evaluate(() => {
        document.documentElement.dataset.theme = 'oled';
        document.documentElement.dataset.colorScheme = 'dark';
      });
      await p.waitForTimeout(300);
      const bg = await p.evaluate(() => getComputedStyle(document.body).backgroundColor);
      check(bg === 'rgb(0, 0, 0)', `true-black: background stays pure black (${bg})`);
      await shot(p, 'a83c-engine-trueblack-1280.png');
      await p.evaluate(() => { delete document.documentElement.dataset.theme; });

      // (10) Embedding flow: choose next -> confirm -> see real 42% progress -> mark ready -> switch -> rollback/finish -> turn off
      await p.locator('[data-embedding-start]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'visible', timeout: 5000 });
      const dlgBody = await p.locator('[role="alertdialog"]').textContent();
      check(/read in again/i.test(dlgBody) && /weaker/i.test(dlgBody), '10: confirmation warns about re-indexing and weaker search');
      await shot(p, 'a83c-embed-confirm-dark-1280.png');
      await p.locator('[role="alertdialog"] button').last().click();
      await p.locator('[data-embedding-progress]').waitFor({ state: 'visible', timeout: 10000 });
      const pct = await p.locator('[data-embedding-pct]').textContent();
      check(/42/.test(pct), `10: shows real server progress (${pct})`);
      check(await p.locator('[data-embedding-switch]').isDisabled(), '10: switch button disabled while re-indexing');
      await shot(p, 'a83c-embed-reindexing-dark-1280.png');

      // Mark ready on stub and refresh
      await p.evaluate(() => fetch('/api/qa-a83c', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ready: true }) }));
      await p.locator('[data-admin-embedding] button[aria-label="Refresh"]').click();
      await p.waitForTimeout(500);
      check(!(await p.locator('[data-embedding-switch]').isDisabled()), '10: switch enabled when server reports ready');
      await p.locator('[data-embedding-switch]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.locator('[data-embedding-previous]').waitFor({ state: 'visible', timeout: 10000 });
      await shot(p, 'a83c-embed-switched-dark-1280.png');

      // Finish switch
      await p.locator('[data-embedding-finish]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.waitForTimeout(500);
      check((await p.locator('[data-embedding-previous]').count()) === 0, '10: finish clears previous model rollback state');

      // Turn off managed embedding
      await p.locator('[data-embedding-off]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.waitForTimeout(500);
      const activeText = await p.locator('[data-embedding-active]').textContent();
      check(/Turned off/i.test(activeText), `10: turned off shows server state (${activeText})`);

      // (11) Reranker flow: enable, pick model, save, reset
      await p.locator('[data-admin-reranker]').scrollIntoViewIfNeeded();
      await p.locator('[data-reranker-switch]').click();
      await p.locator('[data-reranker-select]').selectOption('llamacpp:Synthetic-BGE-Reranker');
      await p.locator('[data-reranker-save]').click();
      await p.locator('[data-reranker-reset]').waitFor({ state: 'visible', timeout: 5000 });
      check(true, '11: reranker saved and reset button appeared');
      await p.locator('[data-reranker-reset]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.waitForTimeout(400);
      check((await p.locator('[data-reranker-reset]').count()) === 0, '11: reranker reset hides reset button');

      // (12) Decision service flow: block credentials, test unreachable, test valid, save, reset
      await p.locator('[data-admin-decision]').scrollIntoViewIfNeeded();
      await p.locator('[data-decision-url]').fill('http://admin:topsecret@decision-alt.example:8040');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(300);
      const credMsg = await p.locator('[data-decision-feedback]').textContent();
      check(!/topsecret|admin:/.test(credMsg), `12: credential URL never echoed (${credMsg})`);
      await p.locator('[data-decision-url]').fill('http://decision-alt.example:9999');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(400);
      check(/could not be reached|not ready/i.test(await p.locator('[data-decision-feedback]').textContent()), '12: 502 test shows plain not-ready sentence');
      await p.locator('[data-decision-url]').fill('http://decision-alt.example:8040');
      await p.locator('[data-decision-timeout]').fill('900');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(400);
      check(/ready/i.test(await p.locator('[data-decision-feedback]').textContent()), '12: valid test reports ready');
      await p.locator('[data-decision-save]').click();
      await p.locator('[data-decision-reset]').waitFor({ state: 'visible', timeout: 5000 });
      check((await p.locator('[data-decision-url]').inputValue()) === 'http://decision-alt.example:8040', '12: saved URL matches server return');
      await p.locator('[data-decision-reset]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.waitForTimeout(400);
      check((await p.locator('[data-decision-url]').inputValue()) === 'http://127.0.0.1:8040', '12: reset restores server default URL');

      // (15) Allowed routing modes on Privacy page
      await p.goto(BASE + '/#/settings/privacy');
      await p.locator('[data-admin-routing-allowed]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-admin-routing-allowed]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(300);
      await checkNoOverflow(p, 'admin-privacy-dark-1280');
      await checkTouchTargets(p, '[data-admin-routing-allowed]', 'routing-allowed-touch');
      await shot(p, 'a83c-privacy-allowed-dark-1280.png');

      // Allow cloud -> asks confirmation explaining it changes where words are sent
      await p.locator('[data-routing-allowed-mode="cloud"] input').click();
      await p.locator('[data-routing-allowed-save]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'visible', timeout: 5000 });
      const routeDlg = await p.locator('[role="alertdialog"]').textContent();
      check(/changes where words are sent/i.test(routeDlg), '15: confirmation explains changing where words are sent');
      await shot(p, 'a83c-routing-confirm-dark-1280.png');
      await p.locator('[role="alertdialog"] button').last().click();
      await p.waitForTimeout(500);
      check(/saved/i.test(await p.locator('[data-routing-allowed-feedback]').textContent()), '15: allowed routing modes saved');

      check(errors.length === 0, `admin-1280: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }

    // 3. Light theme 1280px check
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
      const p = await ctx.newPage();
      await p.goto(BASE + '/');
      await signIn(p, 'qa-v2');
      await p.goto(BASE + '/#/settings/engine');
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-embedding]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);
      await checkNoOverflow(p, 'admin-engine-light-1280');
      await shot(p, 'a83c-engine-light-1280.png');
      await ctx.close();
    }

    // 4. German locale (longest language) at 393px and 320px!
    for (const width of [393, 320]) {
      const ctx = await browser.newContext({ viewport: { width, height: 844 }, colorScheme: 'dark', locale: 'de-DE' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(BASE + '/');
      await signIn(p, 'qa-v2');
      await openMobileEngine(p);
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-embedding]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);
      const deText = await p.locator('[data-admin-embedding]').textContent();
      check(/Embedding-Modell/i.test(deText), `de-${width}: German embedding heading rendered`);
      await checkNoOverflow(p, `de-engine-${width}`);
      await checkTouchTargets(p, '[data-admin-embedding]', `de-embedding-touch-${width}`);
      await checkTouchTargets(p, '[data-admin-reranker]', `de-reranker-touch-${width}`);
      await checkTouchTargets(p, '[data-admin-decision]', `de-decision-touch-${width}`);
      await shot(p, `a83c-engine-de-${width}.png`);

      await p.goto(BASE + '/#/settings/privacy-data');
      await p.locator('[data-admin-routing-allowed]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-routing-allowed]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);
      await checkNoOverflow(p, `de-privacy-${width}`);
      await checkTouchTargets(p, '[data-admin-routing-allowed]', `de-routing-touch-${width}`);
      await shot(p, `a83c-privacy-de-${width}.png`);
      check(errors.length === 0, `de-${width}: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }
  } finally {
    server.kill();
    await new Promise((r) => setTimeout(r, 300));
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    check(false, `${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await runMain(browser);
  } catch (e) {
    check(false, `playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(`v2-a83-c-admin-settings: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
