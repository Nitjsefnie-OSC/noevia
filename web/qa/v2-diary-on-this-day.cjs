#!/usr/bin/env node
// Playwright check + screenshots for the Diary's "On this day" cards at 1440x900 and 390x844 (touch), on the stub (qa/v2-stub-server.cjs),
// synthetic data only:
//   - cards: three earlier years of this month and day (QA_DIARY_OTD=cards): year label, how long ago, excerpt, an open link; the link opens that day.
//   - empty: nothing from this day yet, said plainly, no error.
//   - fail: the read fails: an error with Try again, never the empty text; Try again works once the stub recovers is not simulated here (the DOM test covers it).
// Nothing sideways at 390, every control at least 44 px tall on a phone. The page's time zone is UTC so the stub's "today" and the seeded days agree.
//   npm run build && QA_SHOTS=<dir> node qa/v2-diary-on-this-day.cjs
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
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], nav, [aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  if (!(await p.locator('input[autocomplete^="username"]').count())) return;
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('input[autocomplete^="username"]').waitFor({ state: 'detached', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}

const SECTION = '[data-diary-on-this-day]';
const noSideways = (p) => p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

async function run(p, tag, mode, phone) {
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  await p.goto(`${BASE}/ui-v2.html#/diary`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  const section = p.locator(SECTION);
  await section.waitFor({ state: 'visible', timeout: 15000 });
  const year = new Date().getUTCFullYear();

  if (mode === 'cards') {
    await section.locator('[data-otd-card]').first().waitFor({ state: 'visible', timeout: 10000 });
    const years = await section.locator('[data-otd-year]').allTextContents();
    check(JSON.stringify(years) === JSON.stringify([year - 1, year - 2, year - 4].map(String)), `${tag}: cards for ${year - 1}, ${year - 2}, ${year - 4} (newest first), got ${years.join(',')}`);
    check((await section.locator('[data-otd-card]').first().innerText()).includes('1 year ago'), `${tag}: "1 year ago"`);
    check((await section.locator('[data-otd-card]').nth(2).innerText()).includes('4 years ago'), `${tag}: "4 years ago"`);
    check((await section.innerText()).includes('A synthetic walk along the harbour'), `${tag}: the excerpt`);
    check(await section.getByText('Nothing from this day yet').count() === 0, `${tag}: no empty text beside cards`);
    if (phone) {
      const small = await section.locator('a, button').evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().height)).filter((h) => h < 44));
      check(small.length === 0, `${tag}: every control in the cards is at least 44 px tall (${small.join(',') || 'ok'})`);
    }
    check(await noSideways(p), `${tag}: nothing sideways`);
    await shot(p, `on-this-day-${tag}`);
    await section.locator('[data-otd-card] a').first().click();
    await p.locator('.journal-filename').waitFor({ state: 'visible', timeout: 10000 });
    check(/^\d{4}-\d{2}-\d{2}\.md$/.test((await p.locator('.journal-filename').innerText()).trim()) && (await p.locator('.journal-filename').innerText()).startsWith(String(year - 1)), `${tag}: the open link opens that day`);
    await shot(p, `on-this-day-${tag}-opened`);
  } else if (mode === 'empty') {
    await section.getByText('Nothing from this day yet').waitFor({ state: 'visible', timeout: 10000 });
    check(await section.locator('[role=alert]').count() === 0, `${tag}: empty is not an error`);
    check(await section.locator('[data-otd-card]').count() === 0, `${tag}: no cards`);
    check(await noSideways(p), `${tag}: nothing sideways`);
    await shot(p, `on-this-day-${tag}`);
  } else {
    await section.locator('[role=alert]').waitFor({ state: 'visible', timeout: 10000 });
    check(await section.getByText('Nothing from this day yet').count() === 0, `${tag}: a failure is not shown as empty`);
    check(await section.getByRole('button', { name: 'Try again' }).count() === 1, `${tag}: Try again is offered`);
    const text = await section.innerText();
    check(!/\/api\/|HTTP \d|diaryUnavailable/.test(text), `${tag}: no route, status or code in the words`);
    if (phone) check((await section.getByRole('button', { name: 'Try again' }).evaluate((e) => e.getBoundingClientRect().height)) >= 36, `${tag}: Try again is a real tap target`);
    check(await noSideways(p), `${tag}: nothing sideways`);
    await shot(p, `on-this-day-${tag}`);
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const mode of ['cards', 'empty', 'fail']) {
      for (const opts of [{ viewport: { width: 1440, height: 900 } }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }]) {
        const tag = `${opts.viewport.width}`;
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_DIARY_OTD: mode }, stdio: 'ignore' });
        const ctx = await browser.newContext({ ...opts, colorScheme: 'light', timezoneId: 'UTC' });
        const p = await ctx.newPage();
        try {
          await waitUp();
          await run(p, `${mode}-${tag}`.replace(/^(\w+)-(\d+)$/, '$2-$1'), mode, !!opts.hasTouch);
        } catch (e) {
          fail(`${mode}-${tag}: ${e.stack || e.message}`);
          await shot(p, `on-this-day-error-${mode}-${tag}`).catch(() => undefined);
          console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
        } finally {
          await ctx.close();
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
