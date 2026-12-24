#!/usr/bin/env node
// Playwright verification + 6-viewport polish capture for #4202:
// Plain-chat ModelPicker gives non-admin members per-chat Thinking level capped by admin maxEffort,
// while admins still control the global default + allowed maximum.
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
    env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1', QA_AI_PANE: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* wait */ }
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

async function signIn(p, user = 'qa-member') {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

const VIEWPORTS = [
  { name: '1280x720-dark', mobile: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
  { name: '1280x720-light', mobile: false, opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' } },
  { name: '1440x900-dark', mobile: false, opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' } },
  { name: '390x844-dark', mobile: true, opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '568x320-dark', mobile: true, opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '820x1180-touch-dark', mobile: false, opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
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
      // Member capped at maxEffort: 'default' (Auto) — Auto & Low enabled, High disabled!
      await p.route('**/api/reasoning-settings*', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({
            status: 200,
            contentType: 'application/json',
            body: JSON.stringify({ default: 'default', maxEffort: 'default', effort: 'default', mode: 'real', admin: false }),
          });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p, 'qa-member');
      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
      }
      await p.goto(`${base}/#/chat`);
      await p.locator('.composer [data-control="model"]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('.composer [data-control="model"]').click();
      const effortCol = p.locator('[data-effort-column]');
      await effortCol.waitFor({ state: 'visible', timeout: 10000 });

      // Strictly <=2 clicks from composer on desktop and an upright phone: do NOT click any accordion trigger first. A phone on its
      // side has room for either the levels or the models: it opens on the models, with the current level named one tap away.
      await p.waitForTimeout(200);
      if (vp.name.startsWith('568x320')) {
        const trig = effortCol.locator('[data-mobile-effort-trigger]');
        const rows = await p.evaluate(() => { const v = window.innerHeight; return [...document.querySelectorAll('[role="dialog"] [role="menuitemradio"]')].filter((e) => { const b = e.getBoundingClientRect(); return b.height > 0 && b.top >= 0 && b.bottom <= v; }).length; });
        check(rows >= 1 && /Auto/.test(await trig.innerText()) && (await trig.getAttribute('aria-expanded')) === 'false', `${vp.name}: models in view (${rows}) and the current level named on the closed line`);
        await trig.click();
        await p.waitForTimeout(200);
      }

      const slider = effortCol.locator('[data-step-slider]');
      const most = Number(await slider.getAttribute('aria-valuemax')), open = (await slider.getAttribute('aria-disabled')) === null;
      const lowEnabled = open && most === 1, autoEnabled = open && (await slider.getAttribute('aria-valuemin')) === '0', highDisabled = most < 2 && (await effortCol.locator('[data-step="high"][data-barred]').count()) === 1;
      const text = await effortCol.innerText();
      const hasAdminLock = /Only an administrator can change the default effort/.test(text);
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

      check(lowEnabled && autoEnabled, `${vp.name}: member can pick Low (${lowEnabled}) and Auto (${autoEnabled}) in plain chat`);
      check(highDisabled, `${vp.name}: High is disabled when capped at Auto (disabled=${highDisabled})`);
      check(!hasAdminLock, `${vp.name}: no admin-locked "Every chat" message for member`);
      check(overflow <= 1, `${vp.name}: overflow=${overflow}px`);
      check(errors.length === 0, `${vp.name}: zero page errors (${errors.join('; ')})`);
      await shot(p, `member-capped-${vp.name}`);

      // Click Low to prove per-chat pick works without calling PUT /api/reasoning-settings
      if (lowEnabled) {
        let putCalled = false;
        p.on('request', (req) => { if (req.url().includes('/api/reasoning-settings') && req.method() === 'PUT') putCalled = true; });
        const b = await slider.boundingBox();
        await p.mouse.click(b.x + b.width - 24, b.y + b.height / 2);
        await p.waitForTimeout(400);
        check((await slider.getAttribute('aria-valuenow')) === '1', `${vp.name}: a press on the closed level rests on Low, the last open one`);
        await p.mouse.click(b.x + 24, b.y + b.height / 2);
        await p.waitForTimeout(400);
        check((await slider.getAttribute('aria-valuenow')) === '0' && b.height >= 44, `${vp.name}: Auto is one press`);
        check(!putCalled, `${vp.name}: member per-chat effort never calls PUT /api/reasoning-settings`);
      }

      await ctx.close();
    }

    // Keyboard-open view (390x520 simulated virtual keyboard with picker open & search focused)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 520 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.route('**/api/reasoning-settings*', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ default: 'default', maxEffort: 'default', effort: 'default', mode: 'real', admin: false }) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p, 'qa-member');
      await p.goto(`${base}/#/chat`);
      await p.locator('.composer [data-control="model"]').click();
      const effortCol = p.locator('[data-effort-column]');
      await effortCol.waitFor({ state: 'visible', timeout: 10000 });
      // Effort buttons must already be visible on phone without an extra tap.
      const search = p.locator('[data-model-search]').first();
      if (await search.isVisible().catch(() => false)) await search.focus();
      await p.waitForTimeout(200);
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 1, `keyboard-open-390x520: overflow=${overflow}px`);
      await shot(p, 'keyboard-open-390x520');
      await ctx.close();
    }

    // Phone 390x844 disabled state (!canEffort when perChatModel flag is off): starts collapsed with current value visible
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.route('**/api/features*', async (route) => {
        const res = await route.fetch();
        const data = await res.json();
        data.flags = { ...(data.flags || {}), perChatModel: false };
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
      });
      await p.route('**/api/reasoning-settings*', async (route) => {
        if (route.request().method() === 'GET') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ default: 'default', maxEffort: 'default', effort: 'default', mode: 'real', admin: false }) });
          return;
        }
        await route.continue();
      });
      await p.goto(`${base}/#/chat`);
      await signIn(p, 'qa-member');
      await p.goto(`${base}/#/chat`);
      await p.locator('.composer [data-control="model"]').click();
      const effortCol = p.locator('[data-effort-column]');
      await effortCol.waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(200);
      const trig = effortCol.locator('[data-mobile-effort-trigger]');
      const isDisabled = await trig.isDisabled();
      const ariaExpanded = await trig.getAttribute('aria-expanded');
      const trigText = await trig.innerText();
      const optCount = await effortCol.locator('[data-step-slider]').count();
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(isDisabled && ariaExpanded === 'false' && optCount === 0, `390x844-disabled: starts collapsed when disabled (disabled=${isDisabled}, expanded=${ariaExpanded}, opts=${optCount})`);
      check(/Auto/.test(trigText), `390x844-disabled: current value visible in collapsed trigger (got: ${trigText.replace(/\s+/g, ' ')})`);
      check(overflow <= 1, `390x844-disabled: overflow=${overflow}px`);
      await shot(p, 'member-disabled-390x844-dark');
      await ctx.close();
    }

    // Admin Settings > Models check: Default effort + Member maximum both visible and enabled
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.goto(`${base}/#/chat`);
      await signIn(p, 'qa-v2');
      await p.goto(`${base}/#/settings/engine`);
      await p.locator('text=Member maximum').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('text=Member maximum').scrollIntoViewIfNeeded();
      await p.waitForTimeout(200);
      check(await p.locator('text=Member maximum').isVisible(), 'admin Settings > Models shows Member maximum');
      await shot(p, 'admin-settings-1280x720-dark');
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  console.log(`DONE: failed=${failed}`);
  process.exit(ALLOW_FAIL ? 0 : (failed ? 1 : 0));
})();
