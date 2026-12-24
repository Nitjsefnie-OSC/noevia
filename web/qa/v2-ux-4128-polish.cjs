#!/usr/bin/env node
// Visual polish & layout verification for UX #4128 (Workflows nav entry, Scheduled tab
// workflow timetables + templates, and add-template schedule prompt).
// Synthetic data only; stub server; no production calls.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-shots-4128'));
const PORT = Number(process.env.QA_PORT || 31928);

const VIEWPORTS = [
  { name: '1280x720', width: 1280, height: 720, touch: false, mobile: false },
  { name: '1440x900', width: 1440, height: 900, touch: false, mobile: false },
  { name: '390x844', width: 390, height: 844, touch: true, mobile: true },
  { name: '568x320', width: 568, height: 320, touch: true, mobile: true },
  { name: '820x1180', width: 820, height: 1180, touch: true, mobile: false },
];

const FLOW_ID = 'a'.repeat(32);

async function waitUp(base) {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function checkOverflow(page, label, failures) {
  const res = await page.evaluate(() => {
    const doc = document.documentElement;
    const sw = doc.scrollWidth;
    const cw = doc.clientWidth;
    const dialog = document.querySelector('[role="dialog"]');
    let dialogOverflow = false;
    let dialogClipped = false;
    if (dialog) {
      const dr = dialog.getBoundingClientRect();
      dialogOverflow = dialog.scrollWidth > dialog.clientWidth + 1;
      dialogClipped = dr.left < -1 || dr.right > window.innerWidth + 1 || dr.top < -1 || dr.bottom > window.innerHeight + 1;
    }
    return { sw, cw, dialogOverflow, dialogClipped, iw: window.innerWidth, ih: window.innerHeight };
  });
  if (res.sw > res.cw + 1) {
    failures.push(`${label}: horizontal page overflow (${res.sw} > ${res.cw})`);
  }
  if (res.dialogOverflow) {
    failures.push(`${label}: dialog horizontal overflow`);
  }
  if (res.dialogClipped) {
    failures.push(`${label}: dialog extends outside viewport (${res.iw}x${res.ih})`);
  }
}

async function runOne(browser, base, vp, failures) {
  const opts = {
    viewport: { width: vp.width, height: vp.height },
    colorScheme: 'dark',
    reducedMotion: 'reduce',
    timezoneId: 'America/New_York',
    hasTouch: vp.touch,
    isMobile: vp.mobile,
    ...(vp.mobile ? { deviceScaleFactor: 2 } : {}),
  };
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${base}/api/auth/login/password`, {
    data: { username: 'qa-v2', password: 'qa-v2-password' },
  });
  if (login.status() !== 200) throw new Error(`${vp.name}: login failed (${login.status()})`);

  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => { errors.push(e.message); console.error('PAGEERROR', vp.name, e.message); });
  // quiet console noise from optional stub endpoints
  
  

  const now = Date.now();
  const nextMorning = (() => { const d = new Date(now); d.setDate(d.getDate() + 1); d.setHours(8, 0, 0, 0); return d.getTime(); })();
  let flows = [];

  await page.route(/\/api\/features(\/|$|\?)/, async (route) => {
    const res = await route.fetch();
    let body = {};
    try { body = await res.json(); } catch { /* ignore */ }
    const flags = { ...(body.flags || {}), agents: true, nativeWorkflows: true };
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ...body, flags }) });
  });

  await page.route(/\/api\/agents\/schedules(\/|$|\?)/, async (route) => {
    if (route.request().method() === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          schedules: flows.length === 0 ? [] : [{
            id: 'brief',
            kind: 'brief',
            title: 'Daily brief',
            prompt: '',
            rule: '0 8 * * 1-5',
            timezone: 'America/New_York',
            enabled: true,
            description: 'Weekdays at 08:00',
            nextRunAt: nextMorning,
            nextRun: 'Tomorrow 08:00',
            lastRunAt: null,
            lastResult: null,
            origin: 'migrated_briefing',
            note: null,
          }],
        }),
      });
      return;
    }
    await route.continue();
  });

  await page.route(/\/api\/flows(\/|$|\?)/, async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname;
    const method = req.method();
    let post = {}; try { post = req.postDataJSON() || {}; } catch {}

    if (p === '/api/flows' && method === 'GET') {
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ flows }) });
      return;
    }
    if (p === '/api/flows/runs' && method === 'GET') {
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ runs: [] }) });
      return;
    }
    if (p === '/api/flows/review' && method === 'POST') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          definition: post.definition,
          schedule: post.schedule ? { ...post.schedule, nextRunAt: nextMorning } : null,
          outbound: [],
          digest: 'qa-digest',
        }),
      });
      return;
    }
    if (p === '/api/flows' && method === 'POST') {
      const created = {
        id: FLOW_ID,
        name: post.definition.name,
        description: post.definition.description || '',
        enabled: true,
        inputs: post.definition.inputs || [],
        steps: post.definition.steps || [],
        lastRun: null,
        schedule: post.schedule ? { ...post.schedule, nextRunAt: nextMorning } : null,
        hasHook: false,
      };
      flows = [created];
      await route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ id: FLOW_ID }) });
      return;
    }
    if (p === `/api/flows/${FLOW_ID}/enabled` && method === 'POST') {
      flows = flows.map((f) => (f.id === FLOW_ID ? { ...f, enabled: Boolean(post.enabled) } : f));
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ id: FLOW_ID, enabled: Boolean(post.enabled) }) });
      return;
    }
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({}) });
  });

  const openPanel = async () => {
    const tab = page.locator('[data-tasks-tab="scheduled"]').first();
    if (await tab.isVisible().catch(() => false)) return;
    const pill = page.locator('[data-mobile-tasks-pill]').first();
    if (await pill.isVisible().catch(() => false)) {
      await pill.click();
      await page.locator('[data-tasks-panel]').waitFor({ state: 'visible', timeout: 10000 });
      return;
    }
    const opener = page.locator('[data-inspector-toggle], button[aria-label*="Tasks" i], button[title*="Tasks" i]').first();
    if (await opener.isVisible().catch(() => false)) {
      await opener.click();
      await page.waitForTimeout(250);
    }
  };

  // 1. Agents home -> open Scheduled tab (EMPTY state with templates + visible Workflows entry)
  await page.goto(`${base}/ui-v2.html#/agents`);
  try {
    await page.locator('[data-everything-feed]').waitFor({ state: 'visible', timeout: 12000 });
  } catch (e) {
    console.error('DEBUG', vp.name, 'url=', page.url(), 'text=', (await page.innerText('body').catch(() => '')).slice(0, 400), 'errors=', errors);
    throw e;
  }
  await page.waitForTimeout(400);
  if (vp.mobile) {
    const menuBtn = page.locator('main [data-menu-button]').first();
    if (await menuBtn.isVisible().catch(() => false)) {
      await menuBtn.click();
      await page.waitForTimeout(600);
      await page.screenshot({ path: path.join(SHOTS, `rail-menu-${vp.name}.png`), fullPage: false });
      await page.keyboard.press('Escape');
      await page.waitForTimeout(600);
    }
  }
  await openPanel();
  await page.locator('[data-tasks-tab="scheduled"]').first().waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('[data-tasks-tab="scheduled"]').first().click();
  await page.locator('[data-scheduled-template="morning"]').waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(300);
  await checkOverflow(page, `${vp.name} scheduled-empty`, failures);
  await page.screenshot({ path: path.join(SHOTS, `scheduled-empty-${vp.name}.png`), fullPage: false });

  // 2. Click Add on Good-morning note -> Schedule prompt dialog
  await page.locator('[data-scheduled-template-add="morning"]').click();
  await page.locator('[data-flow-starter-schedule="morning"]').waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(250);
  await checkOverflow(page, `${vp.name} schedule-prompt`, failures);
  await page.screenshot({ path: path.join(SHOTS, `schedule-prompt-${vp.name}.png`), fullPage: false });

  // 3. Confirm daily workflow -> Populated Scheduled tab (agent schedule + workflow timetable + templates)
  await page.locator('[data-flows-starter-confirm]').click();
  await page.locator(`[data-scheduled-flow-row="${FLOW_ID}"]`).waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(300);
  await checkOverflow(page, `${vp.name} scheduled-populated`, failures);
  await page.screenshot({ path: path.join(SHOTS, `scheduled-populated-${vp.name}.png`), fullPage: false });

  // 3b. Re-open Scheduled tab with both agent schedule + workflow timetable
  await page.reload();
  await page.locator('[data-everything-feed]').waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(300);
  await openPanel();
  await page.locator('[data-tasks-tab="scheduled"]').first().click();
  await page.locator('[data-schedule-row="brief"]').waitFor({ state: 'visible', timeout: 10000 });
  await page.locator(`[data-scheduled-flow-row="${FLOW_ID}"]`).waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(250);
  await checkOverflow(page, `${vp.name} scheduled-both`, failures);
  await page.screenshot({ path: path.join(SHOTS, `scheduled-both-${vp.name}.png`), fullPage: false });

  // 4. Open Workflows page via the button in Scheduled tab
  await page.locator('[data-scheduled-open-workflows]').click();
  await page.locator('[data-flows-surface]').waitFor({ state: 'visible', timeout: 10000 });
  await page.locator(`[data-flow-row="${FLOW_ID}"]`).waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(300);
  await checkOverflow(page, `${vp.name} workflows-page`, failures);
  await page.screenshot({ path: path.join(SHOTS, `workflows-page-${vp.name}.png`), fullPage: false });

  if (errors.length) failures.push(`${vp.name}: page errors: ${errors.join('; ')}`);
  console.log(`DONE: ${vp.name}`);
  await ctx.close();
}

async function main() {
  fs.mkdirSync(SHOTS, { recursive: true });
  const srv = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  const base = `http://127.0.0.1:${PORT}`;
  const failures = [];
  let browser;
  try {
    await waitUp(base);
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const vp of VIEWPORTS) {
      await runOne(browser, base, vp, failures);
    }
  } finally {
    if (browser) await browser.close();
    srv.kill();
  }
  if (failures.length) {
    console.error('LAYOUT/CHECK FAILURES:\n' + failures.map((f) => '  - ' + f).join('\n'));
    process.exit(1);
  }
  console.log('PASS: all 5 viewports passed');
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
