#!/usr/bin/env node
// Browser smoke test for the built web client (v2 is the only client). Starts qa/v2-stub-server.cjs on the build in QA_DIST
// (default dist/) and drives real Chrome: "/" and "/ui-v2.html" both load the app, sign-in, the chat home, a Settings page,
// a hard reload that keeps the session, the manifest, and the fonts. Synthetic data only; no real server, model or account.
//   npm run build && node qa/v2-smoke.cjs                 (local: uses Chrome from the machine; QA_SHOTS=<dir> keeps screenshots)
// CI (scripts/qa-ci/run.cjs) sets QA_DIST, QA_PORT, QA_SHOTS, PLAYWRIGHT_MODULE and QA_CHROME_PATH. One "PASS: ..." line per check.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('the stub server did not start');
}

async function signIn(p) {
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html')) || !fs.existsSync(path.join(DIST, 'index.html'))) { fail(`${DIST} has no ui-v2.html and index.html: run npm run build first`); process.exit(1); }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    // The built files: the same page twice, assets under /v2-assets/ only (no classic /assets/ left).
    const indexHtml = fs.readFileSync(path.join(DIST, 'index.html'), 'utf8');
    check(indexHtml === fs.readFileSync(path.join(DIST, 'ui-v2.html'), 'utf8'), 'dist/index.html is the same page as dist/ui-v2.html');
    check(/\/v2-assets\//.test(indexHtml) && !/src="\/assets\/|href="\/assets\//.test(indexHtml), 'the page loads /v2-assets/ and nothing from /assets/');
    check(!fs.existsSync(path.join(DIST, 'assets')), 'no classic assets/ folder in the build');

    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
    const p = await ctx.newPage();
    const errors = [];
    p.on('pageerror', (e) => errors.push(`pageerror ${e.message}`));
    p.on('console', (m) => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) errors.push(`console ${m.text()}`); });
    const failedAssets = [];
    p.on('response', (r) => { if (r.status() >= 400 && /\/(v2-assets|assets)\//.test(r.url())) failedAssets.push(`${r.status()} ${r.url()}`); });

    for (const entry of ['/', '/ui-v2.html']) {
      await p.goto(BASE + entry);
      await p.waitForSelector('#root *', { timeout: 15000 });
      await p.waitForTimeout(500);
      check(await p.evaluate(() => !!document.querySelector('#root *') && document.title.length > 0), `${entry} loads the app`);
    }
    await p.goto(BASE + '/');
    await p.waitForTimeout(800);
    await shot(p, '01-signin');
    await signIn(p);
    await shot(p, '02-chat-home');
    check(await p.locator('[data-profile-button]').count() > 0 || await p.locator('[data-phone-tab="settings"]').count() > 0, 'signed in: the chat home shows the app shell');

    // L38 PR 3: Settings is the profile button's menu.
    await p.locator('[data-profile-button]').first().click();
    await p.getByRole('menuitem', { name: 'Settings' }).click();
    await p.waitForTimeout(800);
    check(await p.getByRole('dialog').count() > 0 || (await p.evaluate(() => window.location.hash)).startsWith('#/settings'), 'Settings opens');
    await shot(p, '03-settings');
    await p.keyboard.press('Escape');
    await p.waitForTimeout(400);

    await p.reload();
    await p.waitForTimeout(1500);
    check(await p.locator('[data-profile-button]').count() > 0, 'a hard reload keeps the session and the app');
    await shot(p, '04-after-reload');

    const manifest = await (await ctx.request.get(`${BASE}/manifest.webmanifest`)).json();
    check(manifest.start_url === '/' && Array.isArray(manifest.icons) && manifest.icons.length > 0, 'the manifest loads with start_url "/" and icons');
    const fonts = await p.evaluate(async () => { await document.fonts.ready; return [...document.fonts].filter((f) => f.status === 'loaded').map((f) => f.family); });
    check(fonts.some((f) => /Onest/.test(f)), `a font loaded (${[...new Set(fonts)].join(', ') || 'none'})`);
    check(failedAssets.length === 0, `no asset answered 4xx/5xx${failedAssets.length ? `: ${failedAssets.join(', ')}` : ''}`);
    check(errors.length === 0, `no page or console errors${errors.length ? `: ${errors.slice(0, 3).join(' | ')}` : ''}`);
  } catch (e) {
    fail(`smoke run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2 smoke: all checks passed');
  process.exit(failed ? 1 : 0);
})();
