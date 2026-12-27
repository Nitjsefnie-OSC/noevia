#!/usr/bin/env node
// Playwright verification + screenshots for a chat the server will not save more of (#311, noevia-rs#941) at 1280x800 and 390x844 (touch),
// light and dark. The stub runs with QA_TOO_LONG=1: chat qa-too-long answers every history save with 413. After one message the chat says it
// is too long, with Start a new chat; the composer is blocked and exactly one save was tried. Start a new chat opens an empty new chat.
// Every wait is on an element that only appears after the change it checks. A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-chat-too-long-311.cjs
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

const tooLongSaves = async () => (await (await fetch(`${BASE}/api/qa-too-long-saves`)).json()).saves;
const TOO_LONG = 'This chat is too long to save more. Start a new chat to keep going.';

async function runViewport(browser, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');

  await p.goto(`${BASE}/ui-v2.html#/chat/qa-too-long`);
  await p.locator('[data-role="assistant"]', { hasText: 'the garden log is up to date' }).waitFor({ state: 'visible', timeout: 10000 });
  check(await tooLongSaves() === 0, `${tag}: opening the chat saves nothing`);
  const text = 'QA too long one more note';
  await p.locator('textarea[aria-label="Message"]').fill(text);
  await p.locator('button[aria-label="Send"]:not([disabled])').click();
  await p.locator('[data-role="assistant"]', { hasText: `to: ${text}` }).last().waitFor({ state: 'visible', timeout: 15000 });
  const note = p.getByRole('status').filter({ hasText: TOO_LONG });
  await note.waitFor({ state: 'visible', timeout: 15000 });
  pass(`${tag}: the chat says it is too long to save more`);
  const start = note.getByRole('button', { name: 'Start a new chat' });
  check(await start.isVisible(), `${tag}: Start a new chat is offered beside it`);
  check(!(await p.getByText('did not save', { exact: false }).count()), `${tag}: no generic save error`);
  check(await p.locator('textarea[aria-label="Message"]').evaluate((el) => !!el.closest('[inert]')), `${tag}: the composer is blocked`);
  check(await tooLongSaves() === 1, `${tag}: exactly one save was tried (${await tooLongSaves()})`);
  const box = await note.boundingBox();
  check(!!box && box.x >= 0 && box.x + box.width <= opts.viewport.width + 1, `${tag}: the note fits the width`);
  await shot(p, `chat-too-long-${tag}`);

  await tap(start);
  await p.waitForFunction(() => window.location.hash === '#/chat', null, { timeout: 10000 });
  const fresh = p.locator('textarea[aria-label="Message"]:visible');
  await fresh.waitFor({ state: 'visible', timeout: 10000 });
  check(!(await p.getByText(TOO_LONG).count()), `${tag}: the new chat has no too-long note`);
  check(!(await p.locator('[data-role="assistant"]').count()), `${tag}: the new chat is empty`);
  check(await fresh.evaluate((el) => !el.closest('[inert]')), `${tag}: the new chat takes a message`);
  check(await tooLongSaves() === 1, `${tag}: no further save of the long chat`);
  await shot(p, `chat-too-long-new-chat-${tag}`);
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
    for (const colorScheme of ['light', 'dark']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_TOO_LONG: '1' }, stdio: 'ignore' });
        try {
          await waitUp();
          await runViewport(browser, opts);
        } catch (e) {
          fail(`${colorScheme}-${opts.viewport.width}: ${e.stack || e.message}`);
        } finally {
          server.kill();
          await new Promise((r) => server.once('exit', r));
        }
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
