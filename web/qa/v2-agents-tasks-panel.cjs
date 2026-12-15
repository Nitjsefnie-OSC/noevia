#!/usr/bin/env node
// L41 PR D1: Collapsible right Tasks panel on Agents home.
// Playwright at 1440x900 (desktop OLED dark) and 390x844 (mobile UA) against the built app + synthetic stub server.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agents-tasks-panel.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31849);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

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

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  check(login.status() === 200, `${tag}: signed in`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  const posts = [];
  p.on('request', (r) => { if (r.method() === 'POST' && /\/api\/agents\/runs$/.test(r.url())) posts.push(r.postData()); });

  // Serve synthetic schedules for the Scheduled tab
  await p.route('**/api/agents/schedules*', async (route) => {
    const req = route.request();
    if (req.method() === 'GET') {
      await route.fulfill({
        status: 200, contentType: 'application/json',
        body: JSON.stringify({
          schedules: [
            {
              id: 'brief', kind: 'brief', title: 'Daily brief', prompt: '', rule: '0 8 * * 1-5', timezone: 'America/New_York',
              enabled: true, description: 'Weekdays at 08:00', nextRunAt: Date.now() + 3600000, nextRun: 'Tomorrow 08:00',
              lastRunAt: null, lastResult: null, origin: 'migrated_briefing', note: null,
            },
          ],
        }),
      });
      return;
    }
    await route.continue();
  });

  await p.goto(`${BASE}/ui-v2.html#/agents`);
  await p.locator('textarea#agent-home-draft').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(500);

  // Capture every item title in AgentHome Needs you & Running before opening the phone drawer
  const needsTitles = await p.locator('[data-agent-section="needs"] [data-agent-row-title]').allInnerTexts();
  const runningTitles = await p.locator('[data-agent-section="running"] [data-agent-row-title]').allInnerTexts();

  if (phone) {
    check(await p.locator('[data-tasks-panel]').count() === 0, `${tag}: Tasks drawer starts closed on phone`);
    await tap(p.locator('header.top button[aria-label*="Tasks"]').first());
    await p.locator('[data-tasks-panel]').waitFor({ state: 'visible', timeout: 10000 });
  } else {
    await p.locator('[data-tasks-panel]').waitFor({ state: 'visible', timeout: 10000 });
  }
  await shot(p, `fix-l41-tasks-all-${tag}`);

  check(await p.locator('[role="tablist"]').count() === 0, `${tag}: no role=tablist on Agents home`);
  check(await p.locator('[data-tasks-panel] [data-tasks-tab="all"]').getAttribute('aria-checked') === 'true', `${tag}: All tab active`);
  check(await p.locator('[data-tasks-panel] [data-tasks-add-input]').isVisible(), `${tag}: one-line quick-add visible`);

  // Consistency check: every item in Needs you and Running must appear in TasksPanel Important group
  const panelText = await p.locator('[data-tasks-panel] [data-tasks-group="important"]').innerText();
  const expected = [...needsTitles, ...runningTitles].map((s) => s.trim()).filter(Boolean);
  check(expected.length >= 4, `${tag}: AgentHome has active runs + code tasks (${expected.length})`);
  for (const title of expected) {
    check(panelText.includes(title), `${tag}: Tasks panel includes "${title}"`);
  }

  // Switch to Scheduled tab
  await tap(p.locator('[data-tasks-panel] [data-tasks-tab="scheduled"]'));
  await p.locator('[data-schedule-row="brief"]').waitFor({ state: 'visible', timeout: 10000 });
  await shot(p, `fix-l41-tasks-scheduled-${tag}`);
  check(await p.locator('[data-schedule-row="brief"]').isVisible(), `${tag}: Scheduled tab renders live schedule`);

  // Back to All and quick-add a synthetic task
  await tap(p.locator('[data-tasks-panel] [data-tasks-tab="all"]'));
  await p.locator('[data-tasks-add-input]').fill('Verify synthetic backup check');
  await tap(p.locator('[data-tasks-add-submit]'));
  await p.locator('[data-tasks-add-started]').waitFor({ state: 'visible', timeout: 10000 });
  check(posts.length === 1, `${tag}: quick-add started one task`);

  check(errors.length === 0, `${tag}: zero page errors${errors.length ? ` (${errors.join('; ')})` : ''}`);
  await ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
    await runViewport(browser, {
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark',
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1',
    });
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
