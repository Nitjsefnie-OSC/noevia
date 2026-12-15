#!/usr/bin/env node
// Playwright verification + screenshots for #282 slice C at 390x844 (touch) and 1280x800.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31795);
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
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
  console.log(`SHOT: ${name}.png`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  // The stub server's session outlives one browser context, so a later viewport may open already signed in.
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

const CHAT_HISTORY = [
  { id: 'u1', role: 'user', content: 'Draft a short summary of the architecture.', createdAt: 1 },
  {
    id: 'a1',
    role: 'assistant',
    content: 'Here is a concise summary of the architecture.',
    model: 'Synth3.5-4B',
    stats: { tokensPerSecond: 42.1, completionTokens: 28, elapsedMs: 660 },
    createdAt: 2,
  },
];

async function runViewport(browser, opts) {
  const tag = String(opts.viewport.width);
  const isMobile = !!opts.isMobile;
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  const pageErrors = [];
  p.on('pageerror', (e) => pageErrors.push(e.message));

  await p.goto(BASE + '/');
  await p.waitForTimeout(600);
  await signIn(p);

  if (isMobile) {
    // 1. History sheet: "Chats and projects" + AccountRow in footer
    const histBtn = p.locator('button[aria-label="Chats and projects"]');
    await histBtn.waitFor({ state: 'visible', timeout: 5000 });
    await histBtn.tap();
    const dlg = p.locator('[role="dialog"]');
    await dlg.waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForTimeout(250);
    const titleText = await dlg.locator('h2').first().innerText();
    const hasAccount = (await dlg.locator('button[aria-label^="Account:"]').count()) > 0;
    const hasGear = (await dlg.locator('button[aria-label="Settings"]').count()) > 0;
    check(titleText.trim() === 'Chats and projects' && hasAccount && !hasGear, `${tag}: history sheet shows "Chats and projects" and the one profile button (no second Settings control)`);
    await shot(p, `${tag}-history-sheet`);
    await p.keyboard.press('Escape');
    await p.waitForTimeout(250);

    // 2. More sheet: "More" heading + Workspace / System groups
    const moreBtn = p.locator('nav[aria-label="Main"] button', { hasText: 'More' });
    await moreBtn.tap();
    await dlg.waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForTimeout(250);
    const moreTitle = await dlg.locator('h2').first().innerText();
    const dlgText = await dlg.innerText();
    check(moreTitle.trim() === 'More' && dlgText.includes('Workspace') && dlgText.includes('System'), `${tag}: More sheet shows heading and Workspace/System groups`);
    await shot(p, `${tag}-more-sheet`);
    await p.keyboard.press('Escape');
    await p.waitForTimeout(250);
  } else {
    // Desktop rail (L38 PR 3): no Settings row and no gear; the profile button at the foot is the one way in
    const nav = p.locator('nav[aria-label="Main"]');
    await nav.waitFor({ state: 'visible', timeout: 5000 });
    const settingsRows = nav.locator('button', { hasText: /^Settings$/ });
    const accountGear = nav.locator('button[aria-label="Settings"]');
    check((await settingsRows.count()) === 0 && (await accountGear.count()) === 0 && (await nav.locator('[data-profile-button]').count()) === 1, `${tag}: desktop rail has no Settings row or gear, and one profile button`);
    await shot(p, `${tag}-desktop-rail`);
  }

  // 3. Open chat history to check reply density + user turn
  await p.route('**/api/chats/*/history', (route) => {
    if (route.request().method() === 'GET') {
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ history: CHAT_HISTORY, revision: 'r1' }) });
    }
    return route.continue();
  });
  await p.goto(BASE + '/#/chat/qa-c1');
  await p.waitForSelector('[data-role="assistant"]', { timeout: 10000 });
  await p.waitForTimeout(300);

  const userTurn = p.locator('[data-role="user"]').first();
  const editBtn = userTurn.locator('button[aria-label="Edit and re-run"]');
  const editSpan = editBtn.locator('span');
  if (isMobile) {
    // On mobile, edit label is hidden and reply Info button opens popover
    const spanVisible = await editSpan.isVisible();
    check(!spanVisible, `${tag}: user-turn Edit and re-run label hidden on narrow container`);
    await shot(p, `${tag}-user-turn`);

    const infoBtn = p.locator('[data-role="assistant"] button[aria-label="Reply details"]').first();
    const box = await infoBtn.boundingBox();
    check(Boolean(box && box.width >= 44 && box.height >= 44), `${tag}: Info button hit area >= 44px (${box ? `${Math.round(box.width)}x${Math.round(box.height)}` : 'none'})`);
    await infoBtn.tap();
    const pop = p.locator('[data-slot="popover-content"]');
    await pop.waitFor({ state: 'visible', timeout: 5000 });
    const popText = await pop.innerText();
    check(popText.includes('42.1 tok/s'), `${tag}: Info popover displays reply stats`);
    await shot(p, `${tag}-reply-info-popover`);
  } else {
    // On desktop, hover user turn to show action row, check visible label and inline stats
    await userTurn.hover();
    await p.waitForTimeout(150);
    const spanVisible = await editSpan.isVisible();
    const inlineStatsVisible = await p.locator('[data-role="assistant"]').first().locator('span', { hasText: 'tok/s' }).isVisible();
    const infoVisible = await p.locator('[data-role="assistant"] button[aria-label="Reply details"]').first().isVisible();
    check(spanVisible && inlineStatsVisible && !infoVisible, `${tag}: desktop shows Edit and re-run label and inline stats without Info button`);
    await shot(p, `${tag}-user-turn`);
  }

  check(pageErrors.length === 0, `${tag}: 0 pageerrors (${pageErrors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await runViewport(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    await runViewport(browser, { viewport: { width: 1280, height: 800 } });
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-nav-density-282c: all checks passed');
  process.exit(failed ? 1 : 0);
})();
