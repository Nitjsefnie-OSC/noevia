#!/usr/bin/env node
// Playwright verification + screenshots for a message too long for the model (#3603, #3491) at 1280x800 and 390x844 (touch). The stub
// runs with QA_REFUSE_LONG=20000, so a longer message is refused as the server does. The refusal shows as a failed reply in the
// server's words (never "ended without any answer text"), the memory gauge does not count the refused message, the next message is
// answered and does not send it again, and all of that is still so after a reload. A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-oversized-message-3603.cjs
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
const REFUSAL = 'This message is too long for the loaded model';
const NO_ANSWER = 'ended without any answer text';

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

async function signIn(p, username) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }); }
}

async function send(p, text) {
  await p.locator('textarea[aria-label="Message"]').fill(text);
  await p.locator('button[aria-label="Send"]:not([disabled])').click();
}

// The gauge's own number. It starts from the stub's measurement (38%); the refused text alone would fill it.
const memory = async (p) => Number(await p.getByRole('meter').first().getAttribute('aria-valuenow'));

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}`;
  await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');

  await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`);
  await p.locator('[data-role="assistant"]', { hasText: 'about 20 GB stays free' }).waitFor({ state: 'visible', timeout: 10000 });
  await p.getByRole('meter').first().waitFor({ state: 'attached', timeout: 10000 });

  const big = 'QA oversized synthetic words. '.repeat(3000);
  await send(p, big);
  const refused = p.locator('[data-role="assistant"]', { hasText: REFUSAL });
  await refused.waitFor({ state: 'visible', timeout: 15000 });
  pass(`${tag}: the refusal shows in the reply, in the server's words`);
  check(!(await p.getByText(NO_ANSWER, { exact: false }).count()), `${tag}: no "without any answer text" line`);
  check(await memory(p) < 80, `${tag}: the gauge does not count the refused message (${await memory(p)}%)`);
  await shot(p, `oversized-refused-${tag}`);

  const next = 'QA short follow-up';
  await send(p, next);
  await p.locator('[data-role="assistant"]', { hasText: `to: ${next}` }).waitFor({ state: 'visible', timeout: 15000 });
  pass(`${tag}: the next message is answered`);
  const sent = await (await fetch(`${BASE}/api/qa-last-chat`)).json();
  check(Array.isArray(sent.history) && sent.history.length >= 6 && !sent.history.some((m) => String(m.content).startsWith('QA oversized')), `${tag}: the refused message is not sent again`);
  check(await memory(p) < 80, `${tag}: the gauge stays low after the reply (${await memory(p)}%)`);

  await p.reload();
  await p.locator('[data-role="assistant"]', { hasText: `to: ${next}` }).waitFor({ state: 'visible', timeout: 15000 });
  await p.getByRole('meter').first().waitFor({ state: 'attached', timeout: 10000 });
  check(await p.locator('[data-role="assistant"]', { hasText: REFUSAL }).count() === 1, `${tag}: the refusal is still there after a reload`);
  check(await memory(p) < 80, `${tag}: the gauge stays low after a reload (${await memory(p)}%)`);
  await shot(p, `oversized-after-reload-${tag}`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const opts of [{ viewport: { width: 1280, height: 800 } }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }]) {
      const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_REFUSE_LONG: '20000' }, stdio: 'ignore' });
      try {
        await waitUp();
        await runViewport(browser, opts);
      } catch (e) {
        fail(`${opts.viewport.width}: ${e.stack || e.message}`);
      } finally {
        server.kill();
        await new Promise((r) => server.once('exit', r));
      }
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
