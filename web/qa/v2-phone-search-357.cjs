#!/usr/bin/env node
// Playwright check for noevia-web#357: on a phone there was no touch way to search chats (the chat filter opened only with Ctrl/Cmd+K).
// The phone drawer "Chats and projects" now has a Search chats button. At 390x844 (touch) this checks, against the offline stub server
// (synthetic data only): the button is in the drawer with its name and a hit area of at least 44x44 px; a tap opens the filter field and
// focuses it; typing narrows the chat list; no keyboard shortcut is used. At 1280x800 the desktop rail's own Search button still opens it
// and the drawer button is not there.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-search-357.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31857);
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

const MATCH = 'QA V2 grocery plan';
const OTHER = 'QA V2 KV offload notes';

async function phoneRun(browser) {
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const p = await ctx.newPage();
  const pageErrors = [];
  p.on('pageerror', (e) => pageErrors.push(e.message));
  await p.goto(BASE + '/');
  await p.waitForTimeout(600);
  await signIn(p);

  const histBtn = p.locator('button[aria-label="Chats and projects"]');
  await histBtn.waitFor({ state: 'visible', timeout: 5000 });
  await histBtn.tap();
  const dlg = p.locator('[role="dialog"]');
  await dlg.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(300);

  const search = dlg.getByRole('button', { name: 'Search chats' });
  check((await search.count()) === 1 && (await search.isVisible()), '390: the drawer shows a visible "Search chats" button (accessible name)');
  const box = await search.boundingBox();
  check(Boolean(box && box.width >= 44 && box.height >= 44), `390: the Search chats hit area is at least 44x44 (${box ? `${Math.round(box.width)}x${Math.round(box.height)}` : 'none'})`);
  const closeBox = await dlg.getByRole('button', { name: 'Close', exact: true }).boundingBox();
  const fmt = (b) => (b ? `${Math.round(b.x)},${Math.round(b.y)} ${Math.round(b.width)}x${Math.round(b.height)}` : 'none');
  check(Boolean(box && closeBox && (box.x + box.width <= closeBox.x + 1 || box.y + box.height <= closeBox.y + 1)), `390: the Search button hit area does not overlap the sheet Close button (search ${fmt(box)}, close ${fmt(closeBox)})`);
  check((await dlg.getByText(MATCH).count()) > 0 && (await dlg.getByText(OTHER).count()) > 0, '390: both synthetic chats are listed before searching');
  await shot(p, '390-drawer-search-button');

  // L38 PR 3: the rail's Search opens the one command palette (the same box as Ctrl/Cmd+K), no inline filter field.
  await search.tap();
  const input = p.locator('input[data-palette-input]');
  await input.waitFor({ state: 'visible', timeout: 5000 });
  const focused = await input.evaluate((el) => el === document.activeElement);
  check(focused, '390: a tap on Search chats opens the palette with focus in it (no keyboard shortcut used)');
  await p.keyboard.type('grocery');
  await p.waitForTimeout(500);
  const rows = p.locator('[data-palette-item]');
  const texts = await rows.allInnerTexts();
  check(texts.some((t) => t.includes(MATCH)) && !texts.some((t) => t.includes(OTHER)), `390: typing "grocery" leaves only the matching chat (${texts.map((t) => t.split('\n')[0]).join(' | ')})`);
  await shot(p, '390-drawer-search-results');

  check(pageErrors.length === 0, `390: 0 pageerrors (${pageErrors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function desktopRun(browser) {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const p = await ctx.newPage();
  const pageErrors = [];
  p.on('pageerror', (e) => pageErrors.push(e.message));
  await p.goto(BASE + '/');
  await p.waitForTimeout(600);
  await signIn(p);
  const nav = p.locator('nav[aria-label="Main"]');
  await nav.waitFor({ state: 'visible', timeout: 5000 });
  check((await p.locator('button[aria-label="Chats and projects"]').count()) === 0, '1280: no phone drawer button on the desktop layout');
  const railSearch = nav.getByRole('button', { name: 'Search chats' });
  check((await railSearch.count()) === 1, '1280: exactly one Search chats button (the rail header), none added by the phone drawer');
  await railSearch.click();
  const input = p.locator('input[data-palette-input]');
  await input.waitFor({ state: 'visible', timeout: 5000 });
  check(await input.evaluate((el) => el === document.activeElement), '1280: the rail Search button opens the palette with focus in it');
  check(pageErrors.length === 0, `1280: 0 pageerrors (${pageErrors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await phoneRun(browser);
    await desktopRun(browser);
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-phone-search-357: all checks passed');
  process.exit(failed ? 1 : 0);
})();
