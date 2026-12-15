#!/usr/bin/env node
// Playwright verification + screenshots for a chat the server will not move (#324) at 1280x800 and 390x844 (touch), light and dark.
// The stub runs with QA_TOO_LONG=1: chat qa-too-long answers every move with 413 "this chat is too long, start a new chat". Moving it into
// QA HomeLab from its rail menu shows the plain too-long line in the rail, sends exactly one move, and leaves the chat a free chat.
// Every wait is on an element that only appears after the change it checks. A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-chat-move-too-long-324.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31824);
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

const tooLongMoves = async () => (await (await fetch(`${BASE}/api/qa-too-long-saves`)).json()).moves;
const TOO_LONG = 'This chat is too long to move, so it stays where it was. Start a new chat there instead.';
const CHAT = 'QA V2 very long chat';
const PROJECT = 'QA HomeLab';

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

  // On the phone the chat list lives in the "Chats" sheet.
  const list = p.locator('section[aria-label="All chats"]');
  const openList = async () => {
    if (!phone || await list.isVisible().catch(() => false)) return;
    await tap(p.getByRole('button', { name: 'Chats' }).first());
    await list.waitFor({ state: 'visible', timeout: 10000 });
  };
  const actions = p.locator(`button[aria-label="${CHAT} actions"]`).first();
  const item = p.getByRole('menuitem', { name: PROJECT, exact: true });
  // A fresh phone page can swallow the first tap while it settles: reload and try again.
  const openMenu = async () => {
    for (let i = 0; i < 3; i++) {
      await openList();
      await actions.waitFor({ state: 'visible', timeout: 10000 });
      await tap(actions);
      try { await item.waitFor({ state: 'visible', timeout: 4000 }); return; } catch { /* try again */ }
      await p.reload({ waitUntil: 'domcontentloaded' });
    }
    throw new Error('the chat menu did not open');
  };

  await openMenu();
  check(await tooLongMoves() === 0, `${tag}: opening the menu moves nothing`);
  await tap(item);
  await openList();
  const note = p.getByRole('alert').filter({ hasText: TOO_LONG });
  await note.waitFor({ state: 'visible', timeout: 10000 });
  pass(`${tag}: the rail says the chat is too long to move`);
  check(!(await p.getByText('Change did not save', { exact: false }).count()), `${tag}: no generic change error`);
  check(await tooLongMoves() === 1, `${tag}: exactly one move was tried (${await tooLongMoves()})`);
  const box = await note.boundingBox();
  check(!!box && box.x >= 0 && box.x + box.width <= opts.viewport.width + 1, `${tag}: the line fits the width`);
  check(await actions.isVisible(), `${tag}: the chat is still in the list`);
  await shot(p, `chat-move-too-long-${tag}`);

  // Still a free chat on screen: its menu still offers QA HomeLab, and no Remove from project.
  await tap(actions);
  await item.waitFor({ state: 'visible', timeout: 10000 });
  check(!(await p.getByRole('menuitem', { name: 'Remove from project', exact: true }).count()), `${tag}: the menu shows it is not in a project`);
  await p.keyboard.press('Escape');
  check(await tooLongMoves() === 1, `${tag}: no retry after the refusal`);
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
