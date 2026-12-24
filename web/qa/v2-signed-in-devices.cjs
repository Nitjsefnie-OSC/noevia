#!/usr/bin/env node
// Browser QA for Settings > Your Noevia account > Signed-in devices: plain names, the raw text under Details and "Sign out all other
// devices", on qa/v2-stub-server.cjs with QA_DEVICES (synthetic devices only). 390 and 1440 wide, light and dark, plus the other
// eight languages on a phone. Screenshots go to QA_SHOTS (default: the system temp folder). One "PASS: ..." line per check.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = Number(process.env.QA_PORT || 31823);
const SHOTS = process.env.QA_SHOTS || path.join(require('node:os').tmpdir(), 'noevia-qa-shots', 'signed-in-devices');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function run(browser, port, { mode, width, height, scheme, locale = 'en-GB' }) {
  const base = `http://127.0.0.1:${port}`;
  const label = `${mode}-${width}-${scheme}${locale === 'en-GB' ? '' : `-${locale}`}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_DEVICES: mode, QA_APPEARANCE: scheme }, stdio: 'ignore' });
  let ctx;
  try {
    for (let i = 0; ; i++) {
      try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ }
      if (i > 100) throw new Error('the stub server did not start');
      await new Promise((r) => setTimeout(r, 100));
    }
    await fetch(`${base}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) });
    ctx = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, locale, hasTouch: width < 768 });
    const p = await ctx.newPage();
    const errors = [];
    p.on('pageerror', (e) => errors.push(e.message));
    await p.goto(`${base}/#/settings/account`);
    const list = p.locator('[data-device-row]');
    await list.first().waitFor({ timeout: 15000 });
    fs.mkdirSync(SHOTS, { recursive: true });
    const shot = (name) => p.screenshot({ path: path.join(SHOTS, `${label}-${name}.png`) });
    const settle = () => p.waitForTimeout(500);
    const others = p.locator('[data-sign-out-others]');
    // The page scrolls itself to the linked group first.
    await p.waitForTimeout(1500);
    // It holds that place until the person scrolls; this script's own scrolling doesn't count as that.
    await p.evaluate(() => window.dispatchEvent(new Event('wheel')));
    await others.scrollIntoViewIfNeeded();
    await settle();
    const names = await p.locator('[data-device-name]').allTextContents();
    if (locale === 'en-GB') check(JSON.stringify(names) === JSON.stringify(['Safari on Mac', 'Chrome on Windows', 'Safari on iPhone', 'Noevia app on Mac', 'Samsung Internet on Android', 'Another device']), `${label}: plain names, this device first (${names.join(', ')})`);
    check(await list.first().getAttribute('data-device-row') === 'this', `${label}: this device is marked`);
    const fits = () => p.evaluate(() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('[data-device-row], [role=alertdialog]')].every((e) => e.scrollWidth <= e.clientWidth + 1));
    check(await fits(), `${label}: nothing runs over the side`);
    if (width < 768) {
      const small = await p.evaluate(() => [...document.querySelectorAll('[data-device-row] button, [data-sign-out-others]')].filter((b) => { const r = b.getBoundingClientRect(); return r.width < 44 || r.height < 44; }).length);
      check(small === 0, `${label}: every button is at least 44 px (${small} smaller)`);
    }
    await list.first().evaluate((e) => e.closest('section').scrollIntoView({ block: 'start' })); await settle();
    await shot('list');
    const details = list.first().locator('[aria-expanded]');
    await details.click();
    check((await list.first().locator('[data-device-raw]').innerText()).startsWith('Mozilla/5.0 (Macintosh;'), `${label}: Details shows the browser's own text`);
    check(await fits(), `${label}: the long text wraps`);
    await settle();
    await shot('details');
    await details.click();

    await others.focus();
    await p.keyboard.press('Enter');
    const dialog = p.locator('[role="alertdialog"]');
    await dialog.waitFor();
    await settle();
    check(await fits(), `${label}: the question fits (${Math.round((await dialog.boundingBox()).height)} px high)`);
    await shot('ask');
    await p.keyboard.press('Escape');
    await dialog.waitFor({ state: 'detached' });
    check(await list.count() === 6, `${label}: Escape signs nobody out`);
    // The dialog hands the focus back one frame after it is gone.
    check(await p.waitForFunction(() => document.activeElement?.hasAttribute('data-sign-out-others'), null, { timeout: 3000 }).then(() => true, () => false), `${label}: the keyboard is back on the button`);
    await others.click();
    await dialog.locator('button').last().click();
    const result = p.locator('[data-others-result]');
    await p.waitForFunction(() => document.querySelector('[data-others-result]')?.textContent, null, { timeout: 8000 });
    await settle();
    const left = await list.count();
    check(left === { 1: 1, some: 2, fail: 6 }[mode], `${label}: ${left} device(s) in the list afterwards`);
    const said = await result.textContent();
    if (locale === 'en-GB') check({ 1: /^All other devices are signed out/, some: /^Some devices are still signed in/, fail: /could not be signed out/ }[mode].test(said), `${label}: says "${said}"`);
    if (mode === '1') check(await result.evaluate((e) => e === document.activeElement), `${label}: the keyboard stands on the result`);
    await result.scrollIntoViewIfNeeded(); await settle();
    await shot('after');
    check(errors.length === 0, `${label}: no page errors ${errors.join('; ')}`);
  } finally {
    if (ctx) await ctx.close();
    server.kill();
  }
}

(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
  let port = PORT;
  const phone = { width: 390, height: 844 }; const desk = { width: 1440, height: 900 };
  try {
    const jobs = [];
    for (const size of [phone, desk]) for (const scheme of ['light', 'dark']) jobs.push({ mode: '1', scheme, ...size });
    for (const locale of ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) jobs.push({ mode: '1', scheme: 'light', locale, ...phone });
    for (const mode of ['some', 'fail']) jobs.push({ mode, scheme: 'light', ...phone });
    // Each has its own server and page, so three run side by side.
    await Promise.all([0, 1, 2].map(async () => { for (let job = jobs.shift(); job; job = jobs.shift()) await run(browser, port++, job); }));
  } catch (e) { check(false, `script error: ${e && e.stack ? e.stack : e}`); }
  await browser.close();
  console.log(failed ? `${failed} check(s) failed` : 'QA passed');
  process.exit(failed ? 1 : 0);
})();
