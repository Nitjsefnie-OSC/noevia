#!/usr/bin/env node
// Playwright verification + 6-viewport polish capture for #4200:
// Gemini card in Settings > Providers / Accounts & AI must follow real stored status from /api/cli-providers
// (no Sign out when state is "unknown" / "Not checked yet", consistent compact controls with Claude and ChatGPT).
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ALLOW_FAIL = process.env.QA_ALLOW_BEFORE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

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
    env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1', QA_PER_CHAT_MODEL: '1' },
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
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

const CLI_UNKNOWN_FIXTURE = {
  providers: [
    { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'unknown', plan: null, email: null, checkedAt: null, canSignIn: true, enabled: true, loginId: null },
    { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: true, version: '0.11.0', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'freebuff', title: 'Freebuff', via: 'Terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
  ],
};

const CLI_UNKNOWN_CHECKED_FIXTURE = {
  providers: [
    { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'unknown', plan: null, email: null, checkedAt: 1700000000000, canSignIn: true, enabled: true, loginId: null },
    { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: true, version: '0.11.0', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'freebuff', title: 'Freebuff', via: 'Terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
  ],
};

const CLI_SIGNED_IN_FIXTURE = {
  providers: [
    { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_in', plan: 'Max', email: 'm…@example.test', checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'signed_in', plan: null, email: null, checkedAt: 2, canSignIn: true, enabled: true, loginId: null },
    { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: true, version: '0.11.0', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null },
    { cli: 'freebuff', title: 'Freebuff', via: 'Terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
  ],
};

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-member');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

async function openGeminiCard(p, base, isPhone) {
  if (isPhone) {
    await p.goto(`${base}/#/settings/accounts-ai`);
    await p.locator('[data-cli-card="agy"]').waitFor({ state: 'visible', timeout: 15000 });
    await p.waitForTimeout(250);
    return { mode: 'cards' };
  }
  await p.goto(`${base}/#/settings/providers`);
  const row = p.locator('[data-pm-row="cli:agy"] button').first();
  await row.waitFor({ state: 'visible', timeout: 15000 });
  await row.click();
  await p.locator('[data-pm-detail="cli:agy"] [data-cli-card="agy"]').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(250);
  return { mode: '2pane' };
}

const VIEWPORTS = [
  { name: '1280x720-dark', phone: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
  { name: '1280x720-light', phone: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' } },
  { name: '1440x900-dark', phone: false, opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' } },
  { name: '390x844-dark', phone: true, opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '568x320-dark', phone: true, opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '820x1180-touch-dark', phone: false, opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
];

(async () => {
  const { child, base } = await startStub();
  const executablePath = process.env.QA_CHROME_PATH || undefined;
  const browser = await chromium.launch({ executablePath });
  try {
    for (const vp of VIEWPORTS) {
      const ctx = await browser.newContext(vp.opts);
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.route('**/api/cli-providers', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CLI_UNKNOWN_FIXTURE) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
      }

      const { mode } = await openGeminiCard(p, base, vp.phone);
      const card = p.locator('[data-cli-card="agy"]').first();
      if (vp.opts.viewport.height < 600) {
        await card.scrollIntoViewIfNeeded();
        await p.waitForTimeout(150);
      }
      const agyStatus = (await card.locator('[data-cli-status]').innerText()).trim();
      const agySignIn = await card.locator('[data-cli-signin]').count();
      const agySignOut = await card.locator('[data-cli-signout]').count();
      const agyRefreshBox = await card.locator('[data-cli-refresh]').boundingBox();
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

      check(agyStatus === 'Not checked yet', `${vp.name} (${mode}): agy status is "Not checked yet" (got "${agyStatus}")`);
      check(agySignIn === 1, `${vp.name} (${mode}): agy shows Sign in`);
      check(agySignOut === 0, `${vp.name} (${mode}): agy hides Sign out when Not checked yet (count=${agySignOut})`);
      if (vp.opts.viewport.width >= 640 && agyRefreshBox) {
        // Also measure Claude's refresh button width in the same layout for consistency
        let claudeW = null;
        if (mode === '2pane') {
          await p.locator('[data-pm-row="cli:claude"] button').first().click();
          await p.locator('[data-pm-detail="cli:claude"] [data-cli-card="claude"]').waitFor({ state: 'visible', timeout: 10000 });
          claudeW = (await p.locator('[data-cli-card="claude"] [data-cli-refresh]').first().boundingBox())?.width ?? null;
          await p.locator('[data-pm-row="cli:agy"] button').first().click();
          await p.locator('[data-pm-detail="cli:agy"] [data-cli-card="agy"]').waitFor({ state: 'visible', timeout: 10000 });
        } else {
          claudeW = (await p.locator('[data-cli-card="claude"] [data-cli-refresh]').first().boundingBox())?.width ?? null;
        }
        if (claudeW != null) {
          const diff = Math.abs(agyRefreshBox.width - claudeW);
          check(diff <= 2, `${vp.name} (${mode}): agy refresh width (${Math.round(agyRefreshBox.width)}px) matches claude (${Math.round(claudeW)}px)`);
        }
      }
      check(overflow <= 1, `${vp.name} (${mode}): overflow=${overflow}px`);
      const signInBox = await card.locator('[data-cli-signin]').boundingBox();
      console.log(`METRICS ${vp.name} (${mode}): signIn=${signInBox ? Math.round(signInBox.width)+"x"+Math.round(signInBox.height) : "none"} refresh=${agyRefreshBox ? Math.round(agyRefreshBox.width)+"x"+Math.round(agyRefreshBox.height) : "none"}`);
      check(errors.length === 0, `${vp.name} (${mode}): zero page errors (${errors.join('; ')})`);
      await shot(p, `gemini-${vp.name}`);

      // On 1280x720 dark, also capture the #/ai or AccountsAi cards comparison if reachable via narrow/cards
      await ctx.close();
    }

    // Keyboard-open view (390x520 simulated virtual keyboard + focused settings search / button)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 520 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.route('**/api/cli-providers', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CLI_UNKNOWN_FIXTURE) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      await p.goto(`${base}/#/settings/accounts-ai`);
      await p.locator('[data-cli-card="agy"]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-cli-card="agy"]').first().scrollIntoViewIfNeeded();
      await p.locator('[data-cli-card="agy"] [data-cli-signin]').focus();
      await p.keyboard.press('Tab');
      await p.keyboard.press('Shift+Tab');
      await p.waitForTimeout(250);
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 1, `keyboard-open-390x520: overflow=${overflow}px`);
      await shot(p, 'keyboard-open-390x520');
      await ctx.close();
    }

    // Checked-unknown state check (R-WIPE): unknown + checkedAt != null keeps Sign out, labelled like needs_attention
    const CHECKED_VPS = [
      { name: 'checked-unknown-1280x720-dark', phone: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
      { name: 'checked-unknown-1280x720-light', phone: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' } },
      { name: 'checked-unknown-390x844-dark', phone: true, opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
      { name: 'checked-unknown-568x320-dark', phone: true, opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
      { name: 'checked-unknown-820x1180-touch-dark', phone: false, opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
    ];
    for (const vp of CHECKED_VPS) {
      const ctx = await browser.newContext(vp.opts);
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (err) => errors.push(err.message));
      await p.route('**/api/cli-providers', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CLI_UNKNOWN_CHECKED_FIXTURE) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
        await p.waitForTimeout(150);
      }
      await openGeminiCard(p, base, vp.phone);
      const card = p.locator('[data-cli-card="agy"]').first();
      if (vp.phone) await card.scrollIntoViewIfNeeded();
      const statusText = (await card.locator('[data-cli-status]').innerText()).trim();
      const signInBtn = card.locator('[data-cli-signin]');
      const signOutBtn = card.locator('[data-cli-signout]');
      const signInCount = await signInBtn.count();
      const signOutCount = await signOutBtn.count();
      const signOutLabel = signOutCount ? (await signOutBtn.getAttribute('aria-label')) || '' : '';
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(/checked at last use/i.test(statusText), `${vp.name}: status is "${statusText}" (not "Not checked yet")`);
      check(signInCount === 1 && signOutCount === 1, `${vp.name}: both Sign in (${signInCount}) and Sign out (${signOutCount}) offered for checked-unknown`);
      check(/^Sign out of Gemini/i.test(signOutLabel), `${vp.name}: Sign out aria-label matches needs-attention pattern ("${signOutLabel}")`);
      check(overflow <= 1, `${vp.name}: overflow=${overflow}px`);
      check(errors.length === 0, `${vp.name}: zero page errors (${errors.join('; ')})`);
      await shot(p, vp.name);
      if (vp.name === 'checked-unknown-1280x720-dark') {
        await signOutBtn.click();
        await p.locator('[data-cli-signout-confirm]').waitFor({ state: 'visible', timeout: 5000 });
        await p.waitForTimeout(300);
        check((await p.locator('[data-cli-signout-dialog]').count()) === 1, `${vp.name}: clicking Sign out opens confirm dialog`);
        await shot(p, 'checked-unknown-confirm-1280x720-dark');
        await p.keyboard.press('Escape');
      }
      await ctx.close();
    }

    // Signed-in state check: when status API returns signed_in for agy, Sign out IS shown
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.route('**/api/cli-providers', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(CLI_SIGNED_IN_FIXTURE) });
          return;
        }
        await route.continue();
      });
      await p.route('**/api/providers', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providers: [
            { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
            { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', enabled: true, chatSource: 'cli:gemini-cli' },
          ] }) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      await openGeminiCard(p, base, false);
      const card = p.locator('[data-cli-card="agy"]').first();
      const signOutCount = await card.locator('[data-cli-signout]').count();
      const signInCount = await card.locator('[data-cli-signin]').count();
      const line = card.locator('[data-cli-gives] button');
      await line.click();
      const useNextText = (await card.locator('[data-cli-gives]').innerText()).trim();
      check(signOutCount === 1 && signInCount === 0, `signed-in agy: Sign out shown (${signOutCount}) and Sign in hidden (${signInCount})`);
      check(/any chat/i.test(useNextText), `signed-in agy: accurate any-chat copy ("${useNextText}")`);
      await shot(p, 'signed-in-1280x720-dark');
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  console.log(`DONE: failed=${failed}`);
  process.exit(ALLOW_FAIL ? 0 : (failed ? 1 : 0));
})();
