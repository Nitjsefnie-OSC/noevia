#!/usr/bin/env node
// Polish & geometry verification for noevia#4238 / #4245 r3:
// Renders an open `tavily_extract` approval with a ~1,500-char URL in real Chromium at
// 1280x720 (desktop) and 390x844 (phone touch) on both Agents home and Task view, verifying
// that the entire URL is visible in an unclamped wrapping <pre data-approval-args> next to
// Approve/Deny with zero clipping and zero horizontal overflow.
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
const BASE = `http://127.0.0.1:${PORT}`;

const LONG_URL = `https://example.invalid/extract?payload=${'synthetic_project_text_'.repeat(64)}END_MARKER_4238`;
const PRETTY_ARGS = JSON.stringify({ urls: [LONG_URL] }, null, 2);
const REASON = 'Network: Code policy requires approval for network';
const DETAIL = `${REASON}\n\n${PRETTY_ARGS}`;

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: true });
  console.log(`SHOT: ${name}.png`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function assertPreVisibleUnclamped(p, surfaceLabel, tag) {
  const pre = p.locator('pre[data-approval-args]').first();
  await pre.waitFor({ state: 'visible', timeout: 15000 });
  const approve = p.locator('button[data-agent-action="approve"]').first();
  await approve.waitFor({ state: 'visible', timeout: 15000 });

  const info = await pre.evaluate((el) => {
    const cs = window.getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return {
      text: el.textContent || '',
      whiteSpace: cs.whiteSpace,
      textOverflow: cs.textOverflow,
      overflowX: cs.overflowX,
      overflowY: cs.overflowY,
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      width: rect.width,
      height: rect.height,
      docScrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    };
  });

  check(info.text.includes(LONG_URL), `${tag} ${surfaceLabel}: full ~1,500-char URL present verbatim (${LONG_URL.length} chars)`);
  check(info.text.includes('END_MARKER_4238'), `${tag} ${surfaceLabel}: tail marker visible`);
  check(info.whiteSpace === 'pre-wrap', `${tag} ${surfaceLabel}: white-space is pre-wrap (${info.whiteSpace})`);
  check(info.textOverflow !== 'ellipsis', `${tag} ${surfaceLabel}: not ellipsized (${info.textOverflow})`);
  check(info.overflowX !== 'hidden' && info.overflowY !== 'hidden', `${tag} ${surfaceLabel}: overflow not hidden (${info.overflowX}/${info.overflowY})`);
  check(info.scrollWidth <= info.clientWidth + 2, `${tag} ${surfaceLabel}: <pre> wraps cleanly without horizontal clipping (${info.scrollWidth} <= ${info.clientWidth})`);
  check(info.scrollHeight <= info.clientHeight + 2, `${tag} ${surfaceLabel}: <pre> has no vertical clipping (${info.scrollHeight} <= ${info.clientHeight})`);
  check(info.docScrollWidth <= info.innerWidth + 2, `${tag} ${surfaceLabel}: zero page horizontal overflow (${info.docScrollWidth} <= ${info.innerWidth})`);
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}x${opts.viewport.height}`;
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  check(login.status() === 200, `${tag}: signed in`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));

  const now = Date.now();
  const runId = 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4';
  const approvalItem = {
    id: 'f-4238-extract',
    runId,
    kind: 'approval',
    channel: 'tasks',
    title: 'Approval needed: tavily_extract',
    createdAt: now - 5000,
    readAt: null,
    dismissedAt: null,
    links: [{ id: runId, title: 'Extract project notes', state: 'needs-input' }],
    agent: 'Noevia agent',
    action: 'tavily_extract',
    detail: DETAIL,
    arguments: PRETTY_ARGS,
    approval: { id: 'ap-4238-extract', state: 'open' },
  };
  const runRow = {
    id: runId,
    title: 'Extract project notes',
    channel: 'tasks',
    state: 'needs-input',
    bucket: 'needs-you',
    elapsedMs: 3200,
    createdAt: now - 6000,
    archived: false,
  };

  await p.route('**/api/agents/feed*', async (route) => {
    if (route.request().method() !== 'GET') { await route.continue(); return; }
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ items: [approvalItem], next: null }) });
  });
  await p.route('**/api/agents/runs*', async (route) => {
    if (route.request().method() !== 'GET') { await route.continue(); return; }
    const u = new URL(route.request().url());
    if (u.pathname === '/api/agents/runs') {
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ runs: [runRow] }) });
      return;
    }
    if (u.pathname === `/api/agents/runs/${runId}`) {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ ...runRow, steps: [], tools: [], toolCalls: 1, outputs: [], attachments: [], steerable: false }),
      });
      return;
    }
    await route.continue();
  });

  // 1. Agents Home (#/agents)
  await p.goto(`${BASE}/ui-v2.html#/agents`);
  await assertPreVisibleUnclamped(p, 'agents-home', tag);
  await shot(p, `agents-home-${tag}`);

  // 2. Task View (#/agents/tasks/<runId>)
  await p.goto(`${BASE}/ui-v2.html#/agents/tasks/${runId}`);
  await assertPreVisibleUnclamped(p, 'task-view', tag);
  await shot(p, `task-view-${tag}`);

  check(errors.length === 0, `${tag}: zero page errors${errors.length ? ` (${errors[0]})` : ''}`);
  await ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' });
    await runViewport(browser, {
      viewport: { width: 390, height: 844 },
      deviceScaleFactor: 2,
      isMobile: true,
      hasTouch: true,
      colorScheme: 'dark',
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
