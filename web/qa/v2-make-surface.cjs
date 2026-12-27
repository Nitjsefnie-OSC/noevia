#!/usr/bin/env node
// L41 PR D5: Make surface build-out (Pages & Spaces with [[wikilinks]]/backlinks, real Outputs & Sandbox, Channels).
// Playwright at 1440x900 (desktop OLED dark) and 390x844 (mobile dark) against built app + synthetic stub server.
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

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

async function waitUp(base) {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function runViewport(browser, base, opts) {
  const tag = `${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  check(login.status() === 200, `${tag}: signed in`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));

  // Inject one synthetic briefing output into GET /api/agents/outputs so the Outputs section renders live cards
  await p.route('**/api/agents/outputs*', async (route) => {
    if (route.request().method() !== 'GET') { await route.continue(); return; }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        outputs: [
          {
            id: 'qa-out-1',
            runId: 'qa-pelican-denied',
            kind: 'briefing',
            title: 'Synthetic Overnight Brief',
            points: ['All synthetic checks green', 'Two sandbox runs active'],
            createdAt: Date.now() - 1200_000,
          },
        ],
      }),
    });
  });

  await p.goto(`${base}/ui-v2.html#/make`);
  await p.locator('[data-surface="make"]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-make-pages]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-make-output-card="qa-out-1"]').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(400);

  check(await p.locator('[data-make-page-card]').count() >= 1, `${tag}: real Spaces pages rendered in Make`);
  check(await p.locator('[data-make-sandbox-row]').count() >= 1, `${tag}: live code sandbox rows rendered in Make`);

  if (phone) {
    const overflow = await p.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
    }));
    check(
      overflow.scrollWidth <= overflow.clientWidth,
      `${tag}: zero horizontal overflow (${overflow.scrollWidth} <= ${overflow.clientWidth})`,
    );

    const targets = await p.evaluate(() => {
      const selectors = [
        '[data-make-space-select]',
        '[data-make-page-create]',
        '[data-make-page-card]',
        '[data-make-save-output]',
        '[data-channel-create]',
      ];
      return selectors.map((sel) => {
        const el = document.querySelector(sel);
        if (!el) return { sel, missing: true, height: 0 };
        const r = el.getBoundingClientRect();
        return { sel, missing: false, height: Math.round(r.height) };
      });
    });
    for (const item of targets) {
      if (!item.missing) {
        check(item.height >= 44, `${tag}: ${item.sel} touch target >= 44px (got ${item.height}px)`);
      }
    }
  }

  await shot(p, phone ? `fix-l41-d5-make-mobile-${tag}` : `fix-l41-d5-make-${tag}`);

  if (phone) {
    // Open a page preview on phone and verify preview also causes zero horizontal overflow
    await tap(p.locator('[data-make-page-card]').first());
    await p.locator('[data-make-page-preview]').waitFor({ state: 'visible', timeout: 10000 });
    const previewOverflow = await p.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
    }));
    check(
      previewOverflow.scrollWidth <= previewOverflow.clientWidth,
      `${tag}: preview zero horizontal overflow (${previewOverflow.scrollWidth} <= ${previewOverflow.clientWidth})`,
    );
  }

  if (!phone) {
    // Create a page with a [[wikilink]] to an existing stub page, verify preview + backlink + reload persistence
    const existingTitle = (await p.locator('[data-make-page-card] span.truncate').first().innerText()).trim();
    await p.locator('[data-make-page-title]').fill('Synthetic Runbook');
    await p.locator('[data-make-page-body]').fill(`Linked to [[${existingTitle}]] for quick reference.`);
    await tap(p.locator('[data-make-page-create]'));
    await p.locator('[data-make-page-preview]').waitFor({ state: 'visible', timeout: 10000 });
    check(await p.locator('[data-make-wikilinks] button').count() >= 1, `${tag}: [[wikilink]] resolved in Make preview`);
    await tap(p.locator('[data-make-wikilinks] button').first());
    await p.locator('[data-make-backlinks]').waitFor({ state: 'visible', timeout: 10000 });
    check((await p.locator('[data-make-backlinks]').innerText()).includes('Synthetic Runbook'), `${tag}: backlink rendered on target page`);
    await shot(p, `fix-l41-d5-make-preview-${tag}`);

    // Reload #/make and verify newly created page persisted on the server
    await p.reload();
    await p.locator('[data-make-pages]').waitFor({ state: 'visible', timeout: 15000 });
    await p.waitForTimeout(400);
    const allCardText = (await p.locator('[data-make-pages]').innerText());
    check(allCardText.includes('Synthetic Runbook'), `${tag}: created page survived reload`);

    // Save real agent output to Space
    await tap(p.locator('[data-make-save-output="qa-out-1"]'));
    await p.locator('[data-make-page-preview]').waitFor({ state: 'visible', timeout: 10000 });
    check((await p.locator('[data-make-page-preview]').innerText()).includes('Synthetic Overnight Brief'), `${tag}: saved agent output into Space`);
  }

  check(errors.length === 0, `${tag}: zero page errors${errors.length ? ` (${errors.join('; ')})` : ''}`);
  await ctx.close();
}

async function withStub(port, fn) {
  const srv = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  const base = `http://127.0.0.1:${port}`;
  try {
    await waitUp(base);
    await fn(base);
  } finally {
    srv.kill();
  }
}

(async () => {
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await withStub(PORT, (base) => runViewport(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: 'dark', timezoneId: 'America/New_York' }));
    await withStub(takePort(), (base) => runViewport(browser, base, {
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark', timezoneId: 'America/New_York',
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17_0 Mobile/15E148 Safari/604.1',
    }));
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
