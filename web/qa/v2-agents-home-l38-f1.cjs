#!/usr/bin/env node
// L38 PR 5 "Agents easy home". Playwright at 1440x900 and 390x844 (touch, mobile UA) against the built app and the synthetic stub server with the Agents
// backend ON and the n8n workspace configured. Checks: one page with the real task composer (no tabs, no activity heatmap, no channels, no layout menu, no
// "UTC" text); a task starts with no project (no projectId in the request) and the approval sent is the one shown; the schedule is ONE line read from the
// stored zone (the browser is put in Asia/Kolkata, the stored schedule is 08:00 UTC, so the line must say 13:30, and nothing is ever written back);
// a Recent row opens the run detail; the Personas and Workflows cards open their pages. Screenshots when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agents-home-l38-f1.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31838);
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
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const ctx = await browser.newContext({ ...opts, timezoneId: 'Asia/Kolkata' });
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  check(login.status() === 200, `${tag}: signed in as the synthetic administrator`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  const posts = [];
  p.on('request', (r) => { if (r.method() === 'POST' && /\/api\/agents\/(runs|feed\/reply)$/.test(r.url())) posts.push(r.postData()); });
  // The stub keeps no schedule: answer it here with 08:00 stored in UTC, and record any write.
  const scheduleWrites = [];
  await p.route('**/api/agents/briefing/schedule', async (route) => {
    if (route.request().method() !== 'GET') { scheduleWrites.push(route.request().method()); await route.fulfill({ status: 200, contentType: 'application/json', body: '{}' }); return; }
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC' } }) });
  });

  // A brief with three points on the first finished run: the home row holds one line, the run's own page must hold all three.
  await p.route('**/api/agents/feed*', async (route) => {
    if (route.request().method() !== 'GET' || !/\/api\/agents\/feed(\?|$)/.test(route.request().url())) { await route.continue(); return; }
    const res = await route.fetch();
    let body = {};
    try { body = await res.json(); } catch { /* keep empty */ }
    const items = Array.isArray(body.items) ? body.items : [];
    items.push({ id: 'qa-brief', kind: 'briefing', runId: 'qa-pelican-denied', channel: 'brief', createdAt: Date.now() - 60000, title: 'Morning brief', points: ['First point alpha', 'Second point beta', 'Third point gamma'], links: [{ id: 'qa-pelican-denied', title: 'Pelican denied', state: 'done' }], readAt: null, dismissedAt: null });
    await route.fulfill({ response: res, json: { ...body, items } });
  });

  await p.goto(`${BASE}/ui-v2.html#/agents`);
  const box = p.locator('textarea#agent-home-draft');
  await box.waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('[data-briefing-line]').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(500);

  // ── One page ──
  const text = await p.locator('body').innerText();
  check(await p.locator('[role="tablist"]').count() === 0, `${tag}: no tabs on #/agents`);
  check(await p.locator('[data-agent-activity]').count() === 0, `${tag}: no activity heatmap`);
  check(await p.locator('[aria-label^="Agent workspace mode"]').count() === 0, `${tag}: no Briefing hub menu`);
  check(!/\bUTC\b/.test(text), `${tag}: no "UTC" text on #/agents`);
  check(!/\b(Stream|Console|Outputs)\b/.test(text), `${tag}: no Stream, Console or Outputs wording`);
  check(await p.locator('[data-agent-composer]').count() === 1, `${tag}: exactly one task composer`);
  check(await p.getByRole('combobox', { name: /project/i }).count() === 0 && await p.locator('[aria-label="Choose project"]').count() === 0, `${tag}: no project picker`);

  // ── The schedule line ──
  const line = (await p.locator('[data-briefing-line]').innerText()).trim();
  check(line === 'Daily brief · 13:30 your time', `${tag}: the schedule line reads the stored UTC time on the viewer's clock (${line})`);
  check(await p.locator('[data-briefing-hour], [data-briefing-save], [data-briefing-enabled]').count() === 0, `${tag}: no edit control on the schedule`);

  // ── The + menu holds approval, Personas and Workflows ──
  await tap(p.locator('[data-bare-plus]'));
  await p.locator('[data-bare-menu]').waitFor({ state: 'visible', timeout: 5000 });
  const approval = (await p.locator('[data-draft-approval]').innerText()).trim();
  check(await p.locator('[data-agent-card="personas"]').count() === 1, `${tag}: Personas shortcut in + menu`);
  check(await p.locator('[data-agent-card="workflows"]').count() === 1, `${tag}: Workflows shortcut in + menu`);
  await tap(p.locator('[data-bare-plus]'));
  await shot(p, `fix-f1-agents-home-${tag}`);

  // ── A task starts with no project, with the approval shown ──
  await box.fill('Tidy the downloads folder');
  await tap(p.locator('[data-draft-send]'));
  await p.locator('[data-draft-open-task]').first().waitFor({ state: 'visible', timeout: 10000 });
  check(posts.length === 1, `${tag}: one task request`);
  const body = posts.length ? JSON.parse(posts[0]) : {};
  check(!('projectId' in body) && !('project' in body), `${tag}: the request has no project (${Object.keys(body).join(', ')})`);
  check(body.approval === 'ask' && /ask/i.test(approval), `${tag}: the approval sent (${body.approval}) is the one shown ("${approval}")`);
  const notice = (await p.locator('[data-draft-open-task]').first().evaluate((a) => a.parentElement.textContent)).trim();
  check(/Open task/.test(notice), `${tag}: routing reply includes Open task link (${JSON.stringify(notice)})`);
  await shot(p, `fix-f1-agents-started-${tag}`);

  // ── Nothing repeats itself or leaks a channel name ──
  check(await p.locator('[data-agent-section="needs"], [data-agent-section="running"]').count() === 0, `${tag}: no duplicate Needs you / Running lists in centre`);
  check(await p.locator('[data-waiting-line]').count() <= 1, `${tag}: one line at most for what waits`);
  check(!/#(tasks|brief|mail)\b/.test(await p.locator('[data-feed-card]').allInnerTexts().then((a) => a.join(' | '))), `${tag}: no "#channel" text in the feed cards`);

  // ── Inline brief link opens the run detail ──
  const briefLink = p.locator('[data-feed-card="briefing"] [data-feed-task-link="qa-pelican-denied"]').first();
  if (await briefLink.count()) {
    await tap(briefLink);
    await p.waitForTimeout(400);
    check(/^#\/agents\/tasks\/.+/.test(await p.evaluate(() => window.location.hash)), `${tag}: brief link opens the run detail (${await p.evaluate(() => window.location.hash)})`);
    // The run view's own Run / Desktop switch (wide screens) is fine; the old page tabs are not.
    const tabNames = await p.locator('[role="tab"]').allInnerTexts();
    check(!tabNames.some((n) => /^(feed|tasks|outputs|access|stream|console)$/i.test(n.trim())), `${tag}: the run page has none of the old page tabs (${tabNames.map((n) => n.trim()).join(', ') || 'no tabs'})`);
    await shot(p, `fix-f1-agents-run-${tag}`);
    // The whole result: every point of the brief, the run it links to, the run's timeline.
    const points = await p.locator('[data-run-detail-point]').allInnerTexts();
    check(points.length === 3 && points[2] === 'Third point gamma', `${tag}: the run page shows all 3 brief points (${points.length})`);
    check(await p.locator('[data-run-detail-link]').count() >= 1, `${tag}: the run page shows the brief's run link`);
    check(await p.locator('[data-run-timeline]').count() === 1, `${tag}: the run page shows the run timeline`);
    await shot(p, `fix-f1-agents-result-${tag}`);
    await tap(p.getByRole('button', { name: /Agent home/ }));
    await p.waitForTimeout(400);
    // Tasks (a row of the Agents list: the rail on a wide screen, the Agents menu on a phone) opens the task list, not the home page it is already on.
    if (phone) await tap(p.locator('main [data-menu-button]'));
    await tap(p.locator('[data-rail-list="agents"] button').filter({ hasText: /^\s*Tasks/ }).first());
    await p.waitForTimeout(400);
    check(await p.evaluate(() => window.location.hash) === '#/agents/tasks', `${tag}: Tasks opens #/agents/tasks`);
    await p.goto(`${BASE}/ui-v2.html#/agents`);
    await p.locator('textarea#agent-home-draft').waitFor({ state: 'visible', timeout: 15000 });
  } else {
    fail(`${tag}: the stub shows no brief link in the feed`);
  }

  // ── The + menu shortcuts open their pages ──
  await tap(p.locator('[data-bare-plus]'));
  await p.locator('[data-agent-card="workflows"]').waitFor({ state: 'visible', timeout: 10000 });
  await tap(p.locator('[data-agent-card="workflows"]'));
  await p.waitForTimeout(400);
  check(await p.evaluate(() => window.location.hash) === '#/agents/workflows', `${tag}: the Workflows shortcut opens Workflows`);
  await p.goto(`${BASE}/ui-v2.html#/agents`);
  await p.locator('[data-bare-plus]').waitFor({ state: 'visible', timeout: 10000 });
  await tap(p.locator('[data-bare-plus]'));
  await p.locator('[data-agent-card="personas"]').waitFor({ state: 'visible', timeout: 10000 });
  await tap(p.locator('[data-agent-card="personas"]'));
  await p.waitForTimeout(400);
  check((await p.evaluate(() => window.location.hash)).startsWith('#/assistants'), `${tag}: the Personas shortcut opens Assistants`);

  check(scheduleWrites.length === 0, `${tag}: the schedule was never written (${scheduleWrites.length} writes)`);
  check(errors.length === 0, `${tag}: no page errors${errors.length ? ` (${errors[0]})` : ''}`);
  await ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'n8n' }, stdio: ['ignore', 'inherit', 'inherit'],
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
    await runViewport(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light',
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1' });
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
