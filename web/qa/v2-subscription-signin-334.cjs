#!/usr/bin/env node
// Playwright verification + screenshots for #334 (subscription sign-in, slice 2): the Accounts & AI sign-in cards and the sign-in sheet against the
// stub's fake runner (QA_AI_PANE=1 QA_CLI_RUNNER=1). In light and dark at 1280 and 390 px: the full sign-in (terminal output, the claude.ai
// address linked and the evil.example one left as text, the code typed into the terminal, exit 0, "Signed in · Max"), Sign out with its
// confirm, and Cancel. A fresh stub per run. Every wait targets an element that only appears after the state change it checks.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
let shots = 0;
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
  shots++;
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
async function signIn(p, user) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  const form = p.locator('input[autocomplete^="username"], button:has-text("Use a password instead")');
  try { await form.first().waitFor({ timeout: 4000 }); } catch { return; }
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForSelector('[data-rail], nav, main', { timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}
// Rows joined without line breaks: a long address wraps onto the next row at 390 px.
const terminalText = async (p) => (await p.locator('[data-cli-terminal] .xterm-rows').innerText().catch(() => '')).replace(/\n/g, '');
async function waitTerminal(p, text) {
  for (let i = 0; i < 100; i++) { if ((await terminalText(p)).includes(text)) return true; await p.waitForTimeout(100); }
  return false;
}
/** A fresh phone page can swallow the first tap (see v2-web-source-links-307.cjs): tap, and tap again if nothing opened. */
async function press(p, tap, loc, until) {
  for (let i = 0; i < 3; i++) {
    await tap(loc);
    try { await p.waitForSelector(until, { timeout: 3000 }); return; } catch { /* tap again */ }
  }
  await p.waitForSelector(until, { timeout: 5000 });
}

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await signIn(p, 'qa-v2');
  await p.goto(`${BASE}/ui-v2.html#/settings/accounts-ai`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('[data-cli-row="claude"]').waitFor({ timeout: 15000 });
  // S4b: a wide Settings > Providers is a list with one account's card beside it; a phone still stacks every card.
  const open = async (cli) => {
    if (phone) return;
    await p.locator(`[data-pm-row="cli:${cli}"] button`).first().click();
    await p.locator(`[data-cli-row="${cli}"]`).waitFor({ timeout: 5000 });
  };
  const rows = [];
  if (phone) rows.push(...await p.locator('[data-cli-row] [data-cli-title]').allInnerTexts());
  else {
    const listed = await p.locator('[data-pm-row^="cli:"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-pm-row').slice(4)));
    for (const cli of listed) { await open(cli); rows.push(...await p.locator('[data-cli-row] [data-cli-title]').allInnerTexts()); }
  }
  check(rows.join('|') === 'Claude (your subscription)|Gemini (your Google account)|ChatGPT (your subscription)|Freebuff', `${tag}: three cards and Freebuff (${rows.join('|')})`);
  await open('agy');
  check((await p.locator('[data-cli-row="agy"] [data-cli-status]').innerText()) === 'Not checked yet', `${tag}: agy reads "Not checked yet"`);
  await open('claude');
  check((await p.locator('[data-cli-row="claude"] code').innerText()) === '2.1.40', `${tag}: version in <code>`);
  await p.locator('[data-cli-cards]').scrollIntoViewIfNeeded();
  await shot(p, `334-rows-${tag}`);

  // Full sign-in.
  const signIn_ = p.locator('[data-cli-card="claude"] [data-cli-signin]');
  await signIn_.scrollIntoViewIfNeeded();
  await shot(p, `334-detail-signed-out-${tag}`);
  await press(p, tap, signIn_, '[data-cli-sheet="claude"]');
  check(await waitTerminal(p, 'Paste code here'), `${tag}: the login's prompt shows in the terminal`);
  check((await terminalText(p)).includes('evil.example'), `${tag}: the evil.example address is in the terminal as text`);
  const link = p.locator('[data-cli-open-page]');
  await link.waitFor({ timeout: 5000 });
  const href = await link.getAttribute('href');
  check(/^https:\/\/claude\.ai\//.test(href || ''), `${tag}: Open sign-in page goes to claude.ai (${href})`);
  check((await link.getAttribute('rel')) === 'noopener noreferrer' && (await link.getAttribute('target')) === '_blank', `${tag}: new tab, noopener noreferrer`);
  check((await p.locator('a[href*="evil.example"]').count()) === 0, `${tag}: no link to evil.example`);
  check(/^Time left: \d+:\d\d$/.test(await p.locator('[data-cli-time-left]').innerText()), `${tag}: time left shown`);
  const fits = await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  check(fits, `${tag}: the page does not scroll sideways with the sheet open`);
  await shot(p, `334-sheet-running-${tag}`);
  await p.locator('[data-cli-terminal]').click();
  await p.keyboard.type('CODE123');
  await p.keyboard.press('Enter');
  await p.locator('[data-cli-exit="done"]').waitFor({ timeout: 10000 });
  check((await p.locator('[data-cli-exit]').innerText()) === 'Signed in.', `${tag}: the sheet says Signed in.`);
  await shot(p, `334-sheet-done-${tag}`);
  await tap(p.locator('[data-cli-close]'));
  await p.locator('[data-cli-sheet]').waitFor({ state: 'detached', timeout: 5000 });
  await p.waitForFunction(() => document.querySelector('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Signed in as s…@gmail.com', null, { timeout: 10000 });
  pass(`${tag}: the card reads Signed in as the masked email, as given`);
  check((await p.locator('[data-cli-card="claude"] [data-cli-plan]').innerText()) === 'Max', `${tag}: plan Max shown beside it`);
  await p.locator('[data-cli-detail="claude"]').scrollIntoViewIfNeeded();
  await shot(p, `334-detail-signed-in-${tag}`);

  // Sign out, with its confirm.
  await press(p, tap, p.locator('[data-cli-card="claude"] [data-cli-signout]'), '[data-cli-signout-dialog]');
  await shot(p, `334-signout-confirm-${tag}`);
  await tap(p.locator('[data-cli-signout-confirm]'));
  await p.waitForFunction(() => document.querySelector('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Not signed in', null, { timeout: 10000 });
  pass(`${tag}: after Sign out the row reads Not signed in`);

  // Cancel.
  await press(p, tap, signIn_, '[data-cli-sheet="claude"]');
  check(await waitTerminal(p, 'Paste code here'), `${tag}: second sign-in started`);
  await tap(p.locator('[data-cli-cancel]'));
  await p.locator('[data-cli-exit="cancelled"]').waitFor({ timeout: 10000 });
  // Playwright's browser reads en-US: American spelling.
  const cancelled = await p.locator('[data-cli-exit]').innerText();
  check(cancelled === 'Sign-in canceled.', `${tag}: Cancel reads Sign-in canceled. (${cancelled})`);
  await shot(p, `334-sheet-cancelled-${tag}`);
  await tap(p.locator('[data-cli-close]'));

  // Freebuff: status only.
  await open('freebuff');
  await p.locator('[data-cli-other-tools] [data-cli-row="freebuff"]').waitFor({ timeout: 5000 });
  check((await p.locator('[data-cli-other-tools] [data-cli-row="freebuff"] [data-cli-signin]').count()) === 0, `${tag}: Freebuff has no Sign in`);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    fail(`${opts.colorScheme}-${opts.viewport.width}: ${e.message.split('\n')[0]}`);
    await shot(p, `334-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
    console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
  } finally { await ctx.close(); }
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
      for (const opts of [{ viewport: { width: 1280, height: 860 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const stub = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1' }, stdio: 'ignore' });
        try {
          await waitUp();
          await runViewport(browser, opts);
        } finally {
          stub.kill();
          await new Promise((r) => setTimeout(r, 300));
        }
      }
    }
  } finally {
    if (browser) await browser.close();
  }
  console.log(`\n${failed ? `FAILED: ${failed}` : 'ALL PASS'} (${shots} screenshots${SHOTS ? ` in ${SHOTS}` : ''})`);
  process.exit(failed ? 1 : 0);
})();
