#!/usr/bin/env node
// Playwright check + screenshots for #189: Settings > Integrations for an administrator whose backup Drive has no owner,
// cannot be reached, or is their own (owner block). Light and dark, 1280x800, against the stub server (synthetic data only).
//   QA_DIST=<built dist> [QA_SHOTS=<dir>] [QA_CHROME_PATH=<chrome>] node qa/v2-backup-claim-189.cjs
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
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

const SCENARIOS = [
  { name: 'unclaimed', env: { QA_BACKUP_SLOT: 'unclaimed' } },
  { name: 'unreadable', env: { QA_BACKUP_SLOT: 'unreadable', QA_CONNECT: 'drive' } },
  { name: 'owner', env: { QA_CONNECT: 'drive' } },
];

async function run(browser, sc) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, ...sc.env }, stdio: 'ignore' });
  try {
    await waitUp();
    for (const scheme of ['light', 'dark']) {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: scheme });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(BASE + '/');
      await p.waitForTimeout(600);
      await signIn(p);
      await p.goto(BASE + '/#/settings/integrations');
      const card = p.locator('[data-connector="gdrive"]');
      await card.waitFor({ state: 'visible', timeout: 10000 });
      await card.scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);
      const tag = `${sc.name}-${scheme}`;
      const sw = await card.locator('button[role="switch"]').count();
      const slot = await card.locator('[data-backup-slot]').count();
      const claim = card.getByRole('button', { name: 'Claim backup' });
      if (sc.name === 'owner') {
        check(sw === 1, `${tag}: owner sees the copy switch`);
        check(slot === 0 && (await claim.count()) === 0, `${tag}: owner sees no claim notice`);
      } else {
        check(sw === 0, `${tag}: no copy switch for a flagged slot`);
        check(slot === 1 && (await claim.count()) === 1, `${tag}: claim notice and button shown`);
        const box = await claim.boundingBox();
        check(!!box && box.height >= 36, `${tag}: Claim backup is a full-size control (${box && Math.round(box.height)}px)`);
        if (sc.name === 'unreadable') check((await card.locator('[role="alert"]', { hasText: 'cannot be reached' }).count()) === 1, `${tag}: unreadable error line`);
        else check((await card.getByText('has no owner').count()) === 1, `${tag}: unclaimed notice`);
        const border = await card.locator('[data-backup-slot]').evaluate((el) => getComputedStyle(el).borderTopWidth);
        check(border === '0px', `${tag}: notice has no outline border (${border})`);
      }
      if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await card.screenshot({ path: path.join(SHOTS, `189-${tag}.png`) }); console.log(`SHOT: 189-${tag}.png`); }
      check(errors.length === 0, `${tag}: no page errors ${errors.join(' | ')}`);
      await ctx.close();
    }
  } finally { server.kill(); await new Promise((r) => setTimeout(r, 300)); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { check(false, `${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    for (const sc of SCENARIOS) await run(browser, sc);
  } catch (e) { check(false, `playwright run threw: ${e && e.message}`); } finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-backup-claim-189: all checks passed');
  process.exit(failed ? 1 : 0);
})();
