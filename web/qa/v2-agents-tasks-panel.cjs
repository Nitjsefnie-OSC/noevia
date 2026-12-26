#!/usr/bin/env node
// L41 PR D2: Everything conversational feed + bare composer + single collapsible right Tasks panel.
// Playwright at 1440x900 (desktop OLED dark) and 390x844 (mobile UA dark) against the built app + synthetic stub server.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agents-tasks-panel.cjs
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
  const posts = [];
  const schedulePosts = [];
  p.on('request', (r) => {
    if (r.method() === 'POST' && /\/api\/agents\/(runs|feed\/reply)$/.test(r.url())) posts.push(r.postData());
    if (r.method() === 'POST' && /\/api\/agents\/(schedules$|feed\/proposals\/[^/]+\/confirm$)/.test(r.url())) schedulePosts.push(r.postData());
  });

  // Serve synthetic schedules for the Scheduled tab while passing POST /api/agents/schedules through to the stub
  await p.route('**/api/agents/schedules*', async (route) => {
    if (route.request().method() === 'GET') {
      const res = await route.fetch();
      let body = {};
      try { body = await res.json(); } catch { /* ignore */ }
      const extra = Array.isArray(body.schedules) ? body.schedules : [];
      await route.fulfill({
        status: 200, contentType: 'application/json',
        body: JSON.stringify({
          schedules: [
            {
              id: 'brief', kind: 'brief', title: 'Daily brief', prompt: '', rule: '0 8 * * 1-5', timezone: 'America/New_York',
              enabled: true, description: 'Weekdays at 08:00', nextRunAt: Date.now() + 3600000, nextRun: 'Tomorrow 08:00',
              lastRunAt: null, lastResult: null, origin: 'migrated_briefing', note: null,
            },
            ...extra,
          ],
        }),
      });
      return;
    }
    await route.continue();
  });

  // Add a synthetic morning check-in brief to GET /api/agents/feed (never intercept /feed/messages or /feed/reply)
  await p.route('**/api/agents/feed*', async (route) => {
    if (route.request().method() !== 'GET' || !/\/api\/agents\/feed(\?|$)/.test(route.request().url())) {
      await route.continue();
      return;
    }
    const res = await route.fetch();
    let body = {};
    try { body = await res.json(); } catch { /* ignore */ }
    const items = Array.isArray(body.items) ? body.items : [];
    items.unshift({
      id: 'qa-checkin-brief', kind: 'briefing', runId: 'qa-pelican-denied', channel: 'brief', createdAt: Date.now() - 1_800_000,
      title: 'Good morning check-in',
      points: ['Overnight synthetic checks passed clean', 'Backup verification queued for tonight'],
      links: [{ id: 'qa-pelican-ongoing', title: 'Pelican ongoing', state: 'running' }],
      readAt: null, dismissedAt: null,
    });
    await route.fulfill({ response: res, json: { ...body, items } });
  });

  await p.goto(`${base}/ui-v2.html#/agents`);
  await p.locator('[data-everything-feed]').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('textarea#agent-home-draft').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(500);

  // Centre has Everything feed + bare composer, and NO duplicate Needs you / Running lists
  check(await p.locator('[data-everything-feed] [data-agent-section="needs"]').count() === 0, `${tag}: no duplicate Needs you section in centre`);
  check(await p.locator('[data-everything-feed] [data-agent-section="running"]').count() === 0, `${tag}: no duplicate Running section in centre`);
  check(await p.locator('[data-bare-composer]').count() === 1, `${tag}: bare composer present`);
  check(await p.locator('[data-bare-mic]').count() === 0, `${tag}: no greyed microphone`);
  check(await p.locator('[data-feed-card="briefing"]').count() >= 1, `${tag}: briefing check-in rendered in centre`);
  check(await p.locator('[data-feed-card="approval"]').count() >= 1, `${tag}: inline approval rendered in centre`);
  check(await p.locator('[role="tablist"]').count() === 0, `${tag}: no role=tablist on Agents home`);

  if (phone) {
    check(await p.locator('[data-tasks-panel]').count() === 0, `${tag}: Tasks drawer starts closed on phone`);
    const pill = p.locator('[data-mobile-tasks-pill]');
    check(await pill.isVisible(), `${tag}: mobile Tasks pill visible`);
    const pillText = (await pill.innerText()).trim();
    const pillCount = /(\d+)/.exec(pillText)?.[1] ?? '';
    await shot(p, `fix-l41-d3-mobile-${tag}`);
    await tap(pill);
    await p.locator('[data-tasks-panel]').waitFor({ state: 'visible', timeout: 10000 });
    const importantRows = await p.locator('[data-tasks-panel] [data-tasks-group="important"] [data-tasks-panel-row]').count();
    check(pillCount !== '' && Number(pillCount) === importantRows, `${tag}: mobile pill (${pillText}) matches Tasks panel Important row count (${importantRows})`);
    await shot(p, `fix-l41-d3-mobile-drawer-${tag}`);
  } else {
    await p.locator('[data-tasks-panel]').waitFor({ state: 'visible', timeout: 10000 });
    await p.locator('[data-rail-channel="ops"]').waitFor({ state: 'visible', timeout: 10000 });
    // D3 rail: two top rows (Everything, Tasks; Make is in the slim menu), #Channels, and Sessions
    const topItems = await p.locator('nav[data-rail-mode="agents"] .side-top button, nav[data-rail-mode="agents"] [data-rail-list="agents"] > .nav-i').evaluateAll((els) =>
      els.map((e) => (e.textContent || '').trim().replace(/\d+$/, '').trim()).filter((t) => t && !/^Search chats/.test(t)),
    );
    check(JSON.stringify(topItems) === JSON.stringify(['Everything', 'Tasks']), `${tag}: two top rows in the Agents menu (${topItems.join(', ')})`);
    check(await p.locator('[data-rail-channel="ops"]').count() === 1 && await p.locator('[data-rail-channel="research"]').count() === 1, `${tag}: #Channels listed in Agents rail`);
    check(await p.locator('[data-agent-sessions]').count() === 1, `${tag}: Sessions section rendered in Agents rail`);
    // D3 polish #1: feed cards match bare composer column width
    const cardBox = await p.locator('[data-feed-card="approval"]').first().boundingBox();
    const compBox = await p.locator('[data-bare-composer]').boundingBox();
    check(Boolean(cardBox && compBox && Math.abs(cardBox.width - compBox.width) <= 2), `${tag}: feed card width (${Math.round(cardBox?.width || 0)}px) matches bare composer width (${Math.round(compBox?.width || 0)}px)`);
    await shot(p, `fix-l41-d3-desktop-${tag}`);
  }

  // Consistency check: single right TasksPanel has all active runs + code tasks
  const panelText = await p.locator('[data-tasks-panel] [data-tasks-group="important"]').innerText();
  for (const title of ['Pelican pending', 'QA synthetic code task', 'Pelican ongoing', 'QA second task']) {
    check(panelText.includes(title), `${tag}: single Tasks panel includes "${title}"`);
  }

  // Switch to Scheduled tab
  await tap(p.locator('[data-tasks-panel] [data-tasks-tab="scheduled"]'));
  await p.locator('[data-schedule-row="brief"]').waitFor({ state: 'visible', timeout: 10000 });
  check(await p.locator('[data-schedule-row="brief"]').isVisible(), `${tag}: Scheduled tab renders live schedule`);
  await tap(p.locator('[data-tasks-panel] [data-tasks-tab="all"]'));

  if (phone) {
    // Close mobile drawer before testing the bare composer in the centre
    await p.keyboard.press('Escape');
    await p.waitForTimeout(300);
  }

  // Bare composer starts a real task and appends user + routed reply bubbles
  await p.locator('textarea#agent-home-draft').fill('Verify synthetic backup check');
  await tap(p.locator('[data-bare-composer] [data-draft-send]'));
  await p.locator('[data-feed-card="user"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('[data-feed-card="agent-route"] [data-draft-open-task]').waitFor({ state: 'visible', timeout: 10000 });
  check(posts.length === 1, `${tag}: bare composer started one real task`);

  // D4: conversational schedule reply in Everything ALWAYS asks first (0 writes before confirm), shows local time (not UTC), then saves on confirm and persists across reload
  await p.locator('textarea#agent-home-draft').fill('Move my brief to weekdays at 7am');
  await tap(p.locator('[data-bare-composer] [data-draft-send]'));
  const propCard = p.locator('[data-feed-card="schedule-proposal"]');
  await propCard.waitFor({ state: 'visible', timeout: 10000 });
  const propText = await propCard.innerText();
  check(/7:00 AM\s+(EST|EDT|ET)/.test(propText) && !propText.includes('(UTC)'), `${tag}: schedule proposal shows local Eastern time, not UTC (${propText.replace(/\s+/g, ' ').trim()})`);
  check(schedulePosts.length === 0, `${tag}: schedule reply never auto-saves before confirmation`);
  await shot(p, phone ? `fix-l41-d4-mobile-${tag}` : `fix-l41-d4-schedule-${tag}`);
  await tap(p.locator('[data-feed-schedule-confirm]'));
  await p.locator('[data-feed-schedule-confirmed]').waitFor({ state: 'visible', timeout: 10000 });
  check(schedulePosts.length === 1, `${tag}: confirming schedule writes once`);
  // Reload Everything and verify confirmed badge persists from server
  await p.reload();
  await p.locator('[data-feed-schedule-confirmed]').waitFor({ state: 'visible', timeout: 10000 });
  check(await p.locator('[data-feed-schedule-confirm]').count() === 0, `${tag}: confirmed schedule state persists across reload`);

  if (!phone) {
    // D3 + D4: clicking #ops opens isolated channel view, sends a channel reply, persists across reload, and never leaks
    await tap(p.locator('[data-rail-channel="ops"]'));
    await p.locator('[data-channel-header="ops"]').waitFor({ state: 'visible', timeout: 10000 });
    check(await p.locator('textarea#agent-home-draft').getAttribute('placeholder') === 'Message #ops', `${tag}: #ops composer placeholder scoped`);
    check(await p.locator('[data-feed-card="user"]').count() === 0, `${tag}: Everything session turn does not bleed into #ops`);

    await p.locator('textarea#agent-home-draft').fill('Check ops disk health');
    await tap(p.locator('[data-bare-composer] [data-draft-send]'));
    await p.locator('[data-feed-card="user"]').waitFor({ state: 'visible', timeout: 10000 });
    // Reload #ops to verify server-persisted channel feed messages
    await p.reload();
    await p.locator('[data-channel-header="ops"]').waitFor({ state: 'visible', timeout: 10000 });
    await p.locator('[data-feed-card="user"]').waitFor({ state: 'visible', timeout: 10000 });
    const opsUserText = await p.locator('[data-feed-card="user"]').first().innerText();
    check(opsUserText.includes('Check ops disk health'), `${tag}: #ops reply persisted across reload`);
    await shot(p, `fix-l41-d4-desktop-${tag}`);

    // Switching to #research must NOT show #ops persisted messages
    await tap(p.locator('[data-rail-channel="research"]'));
    await p.locator('[data-channel-header="research"]').waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(300);
    check(await p.locator('[data-feed-card="user"]').count() === 0, `${tag}: #ops persisted messages never bleed into #research`);

    // D3 polish #2: Usage today is reachable in Models > Usage (#/engine/usage)
    await p.goto(`${base}/ui-v2.html#/engine/usage`);
    await p.locator('[data-models-agent-usage]').waitFor({ state: 'visible', timeout: 10000 });
    const usageText = await p.locator('[data-models-agent-usage]').innerText();
    check(/508 of 300,000 tokens today/.test(usageText), `${tag}: Models > Usage shows Agents Usage today (${usageText.replace(/\s+/g, ' ').trim()})`);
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
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1',
    }));
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
