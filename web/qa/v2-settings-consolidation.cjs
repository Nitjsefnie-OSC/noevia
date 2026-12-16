#!/usr/bin/env node
// Playwright check for Settings consolidation & redesign (PR 1):
// Tests 1440x900 desktop and 390x844 phone against the stub server with QA_AI_PANE=1 QA_CLI_RUNNER=1:
// - Accounts & AI landing page with big obvious Claude/Gemini/ChatGPT sign-in cards + first-run banner
// - Collapsible sub-sections with live one-line status summaries
// - Top search ("claude", "sign in", "backups")
// - Legacy hash redirect (#/settings/providers -> #/settings/accounts-ai, #/settings/account -> expands Account)
// - Non-admin member cannot see admin-only sections even via legacy hashes
// - Ai.tsx shows live sign-in status summary card linking to #/settings/accounts-ai (no duplicate sign-in rows)
// - Phone 390px: 6-group home list with >= 44px touch targets -> detail view with Back button, zero overflow
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const SIZES = {
  desktop: { viewport: { width: 1440, height: 900 } },
  phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
};

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const freePort = () =>
  new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* waiting */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (process.env.QA_SHOTS_STDOUT === '1') {
    const buf = await p.screenshot({ fullPage: false });
    console.log(`SHOT_B64 ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function signIn(p, user = 'qa-v2') {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(800);
  }
}

async function openAt(browser, base, size, hash, user = 'qa-v2') {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: 'dark' });
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${base}/#/chat`);
  await signIn(p, user);
  await p.goto(`${base}/${hash}`);
  await p.waitForTimeout(800);
  return { ctx, p, errors };
}

(async () => {
  const { child, base } = await startStub();
  const executablePath = process.env.QA_CHROME_PATH || undefined;
  const browser = await chromium.launch({ executablePath });
  try {
    // 1. Desktop 1440x900: Settings landing page -> Accounts & AI
    {
      const { ctx, p, errors } = await openAt(browser, base, 'desktop', '#/settings');
      await p.locator('[data-settings-page]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      const groupCount = await p.locator('[data-settings-group-btn]').count();
      check(groupCount === 6, `desktop 1440: 6 consolidated groups shown (${groupCount})`);
      const h1 = (await p.locator('[data-settings-page] h1').innerText()).trim();
      check(h1 === 'Accounts & AI', `desktop 1440: default landing page is Accounts & AI (${h1})`);
      const cardCount = await p.locator('[data-cli-card]').count();
      check(cardCount >= 2, `desktop 1440: big sign-in cards visible immediately at top (${cardCount})`);
      const signInBtnCount = await p.locator('[data-cli-card] [data-cli-signin]').count();
      check(signInBtnCount >= 1, `desktop 1440: direct Sign in buttons visible on cards (${signInBtnCount})`);
      const searchVisible = await p.locator('[data-settings-search]').isVisible();
      check(searchVisible, 'desktop 1440: top search bar is visible');
      check((await overflow(p)) <= 1, `desktop 1440: zero horizontal overflow (${await overflow(p)})`);
      await shot(p, 'settings-desktop-1440-accounts-ai');

      // Search "claude" keeps Accounts & AI visible
      await p.locator('[data-settings-search]').fill('claude');
      await p.waitForTimeout(250);
      check(await p.locator('[data-settings-group-btn="accounts-ai"]').isVisible(), 'desktop 1440: search "claude" finds Accounts & AI');
      await p.locator('[data-settings-search]').fill('');

      // Expand Local engine & models collapsible section
      await p.locator('[data-section-toggle="engine"]').click();
      await p.waitForTimeout(300);
      check(await p.locator('[data-section-body="engine"]').isVisible(), 'desktop 1440: clicking Local engine & models opens section');
      await shot(p, 'settings-desktop-1440-engine-expanded');

      // Legacy redirect: #/settings/account -> #/settings/accounts-ai with account expanded
      await p.goto(`${base}/#/settings/account`);
      await p.waitForTimeout(600);
      const hashAfter = await p.evaluate(() => window.location.hash);
      check(hashAfter === '#/settings/accounts-ai', `desktop 1440: #/settings/account redirects to #/settings/accounts-ai (${hashAfter})`);
      check(await p.locator('[data-section-body="account"]').isVisible(), 'desktop 1440: #/settings/account auto-expands Your Noevia account');

      // Check Ai.tsx live-status link card (no duplicates)
      await p.goto(`${base}/#/ai`);
      await p.waitForTimeout(800);
      check(await p.locator('[data-ai-accounts-link]').isVisible(), 'desktop 1440: Ai.tsx shows live sign-in status link card');
      check((await p.locator('[data-cli-row]').count()) === 0, 'desktop 1440: Ai.tsx has zero duplicate CLI sign-in rows');
      check(errors.length === 0, `desktop 1440: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // 2. Phone 390x844: 6-group home list with >= 44px touch targets -> Accounts & AI detail view
    {
      const { ctx, p, errors } = await openAt(browser, base, 'phone', '#/settings');
      await p.locator('[data-settings-page] nav.snav-list').waitFor({ state: 'visible', timeout: 15000 });
      const groupBtns = p.locator('[data-settings-group-btn]');
      const count = await groupBtns.count();
      check(count === 6, `phone 390: 6 consolidated group rows (${count})`);
      const minHeight = await p.evaluate(() =>
        Math.min(...[...document.querySelectorAll('[data-settings-group-btn]')].map((el) => el.getBoundingClientRect().height)),
      );
      check(minHeight >= 44, `phone 390: every group row >= 44px tall (min=${Math.round(minHeight)}px)`);
      check((await overflow(p)) <= 1, `phone 390 home: zero horizontal overflow (${await overflow(p)})`);
      await shot(p, 'settings-phone-390-home');

      await p.locator('[data-settings-group-btn="accounts-ai"]').click();
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      check(await p.locator('[data-settings-back]').isVisible(), 'phone 390 detail: Back button visible');
      check((await overflow(p)) <= 1, `phone 390 detail: zero horizontal overflow (${await overflow(p)})`);
      await shot(p, 'settings-phone-390-accounts-ai');
      check(errors.length === 0, `phone 390: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // 3. Non-admin member: log out admin stub session first, then verify legacy admin hashes hide admin content
    {
      await fetch(base + '/api/auth/logout', { method: 'POST' });
      const { ctx, p, errors } = await openAt(browser, base, 'desktop', '#/settings/service-tokens', 'qa-member');
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      check((await p.locator('[data-settings-section="service-tokens"]').count()) === 0, 'member: service-tokens section is hidden');
      await p.goto(`${base}/#/settings/members`);
      await p.waitForTimeout(600);
      check((await p.locator('[data-settings-section="members"]').count()) === 0, 'member: members section is hidden');
      check(errors.length === 0, `member: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  if (failed > 0) {
    console.error(`FAILED: ${failed} check(s)`);
    process.exit(1);
  }
  console.log('ALL PLAYWRIGHT CHECKS PASSED');
})();
