#!/usr/bin/env node
// Playwright verification + screenshots at 1280x800 and 390x844 (touch), light and dark, of what GET /api/code/harnesses feeds (the
// coding agents in the Agents composer's "+" menu and in Settings > Accounts & AI > Agent providers, an unavailable one in plain words)
// and of the chat's "Answered by cloud" chip and "Busy, using …" notice, live and (#291) on a reloaded saved chat. Runs the stub with
// QA_HARNESSES=1. The Always / Ask / Never panel is on no page today; tests/client/v2-agent-harnesses.test.cjs covers the component.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agent-harnesses.cjs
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

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name, fullPage = false) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage });
  console.log(`SHOT: ${name}.png`);
};
const api = (p, method = 'POST') => fetch(`${BASE}${p}`, { method, headers: { 'content-type': 'application/json' }, body: '{}' });

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, username) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function newPage(browser, opts, username) {
  await api('/api/auth/logout');
  const ctx = await browser.newContext(opts);
  // The run chooser sits in the Agents composer, which shows with "Show unfinished features" on (an administrator's switch, kept in this browser).
  await ctx.addInitScript(() => { try { localStorage.setItem('noevia.v2.showUnfinished', 'true'); } catch { /* ignore */ } });
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, username);
  return { ctx, p };
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}-${opts.colorScheme || 'light'}`;
  const touch = !!opts.hasTouch;
  const tap = (loc) => (touch ? loc.tap() : loc.click());
  const { ctx, p } = await newPage(browser, opts, 'qa-v2');

  // ── Agents: the composer's "+" menu lists the server's coding agents ──
  await p.goto(`${BASE}/ui-v2.html#/agents`);
  const plus = p.locator('[data-bare-plus]').first();
  await plus.waitFor({ state: 'visible', timeout: 15000 });
  if (touch) check((await plus.boundingBox()).height >= 43.5, `${tag}: the + button is 44 px tall on the phone`);
  await tap(plus);
  const menu = p.locator('[data-bare-menu]');
  await menu.locator('[data-draft-harness]').nth(3).waitFor({ state: 'visible', timeout: 15000 });
  check(await menu.locator('[data-draft-harness]').count() === 4, `${tag}: four coding agents from the server`);
  check((await menu.locator('[data-draft-harness="qa-harness-a"]').textContent()).includes('QA harness A'), `${tag}: labels come from the server`);
  check(await menu.locator('[data-draft-harness]:not([disabled])').count() === 0, `${tag}: tasks run on Auto only, so none can be picked`);
  check(await menu.locator('button[aria-pressed="true"]', { hasText: /^\s*Auto$/ }).count() === 1, `${tag}: Auto is chosen`);
  check(!/cannot_pin/.test(await menu.textContent()), `${tag}: no raw reason code`);
  await shot(p, `composer-menu-${tag}`);
  await p.keyboard.press('Escape');

  // ── Settings: Agent providers ──
  await p.goto(`${BASE}/ui-v2.html#/settings/accounts-ai#agent-providers`);
  const rows = p.locator('[data-agent-provider]');
  await rows.nth(3).waitFor({ state: 'visible', timeout: 15000 });
  check(await rows.count() === 4, `${tag}: four rows in Agent providers`);
  const unavailable = p.locator('[data-agent-provider="qa-harness-d"]');
  check(await unavailable.locator('[data-agent-provider-reason]').isVisible(), `${tag}: the unavailable agent says why`);
  check(!/cannot_pin/.test(await p.locator('[data-agent-providers]').textContent()), `${tag}: no raw reason code in Settings`);
  check(await p.locator('[data-agent-provider="qa-harness-b"]').getAttribute('data-state') === 'attention', `${tag}: a signed-out agent needs attention`);
  check(await p.locator('[data-agent-provider="qa-harness-c"]').getAttribute('data-state') === 'ready', `${tag}: a signed-in agent is ready`);
  await unavailable.scrollIntoViewIfNeeded();
  await shot(p, `agent-providers-${tag}`);

  // ── Chat: "Answered by cloud" and "Busy, using …" ──
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  const msg = p.locator('textarea[aria-label="Message"]').first();
  await msg.waitFor({ state: 'visible', timeout: 15000 });
  await msg.fill('QA cloud-answer please');
  await msg.press('Enter');
  await p.locator('[data-testid="answered-by-cloud"]').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await p.locator('[data-testid="answered-by-cloud"]').first().textContent()) === 'Answered by cloud · QA cloud account', `${tag}: cloud chip with the label`);
  await p.waitForTimeout(1500);
  await shot(p, `cloud-chip-${tag}`);
  await msg.fill('QA busy-lane please');
  await msg.press('Enter');
  await p.locator('[data-testid="overflow-notice"]').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await p.locator('[data-testid="overflow-notice"]').first().textContent()) === 'Busy, using QA quick lane', `${tag}: busy notice with the label`);
  check(await p.locator('[data-testid="answered-by-cloud"]').count() === 1, `${tag}: the second reply has no cloud chip`);
  await p.waitForTimeout(1500);
  await shot(p, `busy-notice-${tag}`);

  // ── #291: a saved chat keeps both after a reload ──
  await p.goto(`${BASE}/ui-v2.html#/chat/qa-disclosure`);
  await p.reload();
  await p.locator('[data-testid="answered-by-cloud"]').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await p.locator('[data-testid="answered-by-cloud"]').first().textContent()) === 'Answered by cloud · QA cloud account', `${tag}: reloaded chat keeps the cloud chip`);
  await p.locator('[data-testid="overflow-notice"]').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await p.locator('[data-testid="overflow-notice"]').first().textContent()) === 'Busy, using QA quick lane', `${tag}: reloaded chat keeps the busy notice`);
  check(!(await p.locator('body').textContent()).includes('image_gen'), `${tag}: no slot code after reload`);
  await p.waitForTimeout(500);
  await shot(p, `reloaded-disclosure-${tag}`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_HARNESSES: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light', 'dark']) {
      await runViewport(browser, { viewport: { width: 1280, height: 800 }, colorScheme });
      await runViewport(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme });
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
