#!/usr/bin/env node
// L41 PR D6: RunDetail live progress, mid-run steering, persisted outputs, redacted tools + Diary (hidden).
// Playwright at 1440x900 (desktop OLED dark) and 390x844 (mobile dark) against built app + synthetic stub server.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31875);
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

  // 1. Open finished fixture run (outputs + steps + redacted tools + Diary (hidden))
  await p.goto(`${base}/ui-v2.html#/agents/tasks/qa-pelican-denied`);
  await p.locator('[data-run-detail="qa-pelican-denied"]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-run-detail-steps]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-run-detail-outputs]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-run-detail-tools]').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(300);

  check(await p.locator('[data-run-output-card="report.md"]').isVisible(), `${tag}: persisted report.md output card visible`);
  check(await p.locator('[data-run-tool-diary-hidden]').isVisible(), `${tag}: Diary (hidden) placeholder rendered`);
  const toolsText = await p.locator('[data-run-detail-tools]').innerText();
  check(toolsText.includes('api_key: [hidden]') && toolsText.includes('https://api.example.com/v1/items') && !toolsText.includes('stub_secret') && !toolsText.includes('sk-proj-stubsecret123'), `${tag}: allowlist-redacted tool arg displayed`);

  // Preview output inline
  await tap(p.locator('[data-run-output-preview-btn="report.md"]'));
  await p.locator('[data-run-output-preview="report.md"]').getByText('Synthetic run summary').waitFor({ state: 'visible', timeout: 10000 });
  check((await p.locator('[data-run-output-preview="report.md"]').innerText()).includes('Synthetic run summary'), `${tag}: output Markdown preview rendered`);

  if (phone) {
    const overflow = await p.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
    }));
    check(overflow.scrollWidth <= overflow.clientWidth, `${tag}: finished RunDetail zero horizontal overflow (${overflow.scrollWidth} <= ${overflow.clientWidth})`);

    const targets = await p.evaluate(() => {
      const sels = [
        '[data-run-output-preview-btn="report.md"]',
        '[data-run-output-download="report.md"]',
        '[data-run-output-save="report.md"]',
      ];
      return sels.map((sel) => {
        const el = document.querySelector(sel);
        if (!el) return { sel, missing: true, height: 0 };
        return { sel, missing: false, height: Math.round(el.getBoundingClientRect().height) };
      });
    });
    for (const t of targets) {
      if (!t.missing) check(t.height >= 44, `${tag}: ${t.sel} touch target >= 44px (got ${t.height}px)`);
    }
  }

  await shot(p, phone ? `fix-l41-d6-rundetail-mobile-${tag}` : `fix-l41-d6-rundetail-${tag}`);

  // 2. Start a real task run (kind: "task") and test mid-run steering on its RunDetail
  const created = await ctx.request.post(`${base}/api/agents/runs`, {
    headers: { 'x-csrf-token': 'qa-v2-csrf' },
    data: { kind: 'task', prompt: 'Audit synthetic storage pool' },
  });
  check(created.status() === 202, `${tag}: created task run for mid-run steering`);
  const { runId } = await created.json();
  await p.goto(`${base}/ui-v2.html#/agents/tasks/${runId}`);
  await p.locator(`[data-run-detail="${runId}"]`).waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-run-steer-input]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-run-steer-input]').fill('Check NVMe temperatures first');
  await tap(p.locator('[data-run-steer-send]'));
  await p.locator('[data-run-steer-item]').first().waitFor({ state: 'visible', timeout: 10000 });
  check((await p.locator('[data-run-steer-list]').innerText()).includes('Check NVMe temperatures first'), `${tag}: mid-run steer queued and listed`);

  if (phone) {
    const overflow2 = await p.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
    }));
    check(overflow2.scrollWidth <= overflow2.clientWidth, `${tag}: active RunDetail zero horizontal overflow (${overflow2.scrollWidth} <= ${overflow2.clientWidth})`);
    const steerBtnH = await p.evaluate(() => Math.round(document.querySelector('[data-run-steer-send]')?.getBoundingClientRect().height || 0));
    check(steerBtnH >= 44, `${tag}: [data-run-steer-send] touch target >= 44px (got ${steerBtnH}px)`);
  }

  check(errors.length === 0, `${tag}: zero page errors${errors.length ? ` (${errors.join('; ')})` : ''}`);
  await ctx.close();
}

async function withStub(port, fn) {
  const srv = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_D6_FIXTURES: '1', QA_CODE: '1' },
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
    await withStub(PORT + 1, (base) => runViewport(browser, base, {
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
