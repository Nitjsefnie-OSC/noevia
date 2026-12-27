#!/usr/bin/env node
// Playwright check + pictures of the theme picker: hold to see, Compare, Undo. 1280x800, 390x844 touch, 844x390 touch. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-theme-compare.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone, scheme] of [[1280, 800, false, 'dark'], [390, 844, true, 'dark'], [390, 844, true, 'light'], [844, 390, true, 'dark']]) {
      const at = `${w}-${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
      if (scheme === 'light') { await p.getByText('Light', { exact: true }).first().tap(); await p.waitForFunction(() => document.documentElement.dataset.theme === 'light', null, { timeout: 4000 }); }
      const tile = (id) => p.locator(`.swatch:has(i[data-preset="${id}"])`);
      await tile('pine').waitFor({ state: 'visible', timeout: 15000 });
      await tile('pine').evaluate((el) => el.scrollIntoView({ block: 'center' }));
      const preset = () => p.evaluate(() => document.documentElement.dataset.preset ?? 'burgundy');
      const start = await preset();
      const down = (type) => tile('pine').dispatchEvent(type, { bubbles: true, button: 0, clientX: 20, clientY: 20, pointerType: phone ? 'touch' : 'mouse' });
      await down('pointerdown'); await p.waitForTimeout(420);
      check((await preset()) === 'pine', `${at}: holding shows the theme`);
      { const look = (id) => tile(id).evaluate((el) => getComputedStyle(el.querySelector('i')).outlineColor); await p.waitForTimeout(250); check((await look('pine')) !== (await look('slate')), `${at}: the held theme is marked`); const ring = (id) => tile(id).evaluate((el) => !/rgba\(0, 0, 0, 0\)|transparent/.test(getComputedStyle(el.querySelector('i')).outlineColor)); check(await ring('pine') && !(await ring('burgundy')), `${at}: the outline is on the theme you see`); } await shot(p, `hold-${at}`);
      await down('pointerup'); await p.waitForTimeout(80);
      check((await preset()) === start, `${at}: letting go puts it back`); check((await p.locator('.swatch[data-held]').count()) === 0, `${at}: and nothing stays marked`);
      const press = (l) => (phone ? l.tap() : l.click());
      await press(tile('cobalt')); await p.locator('[data-theme-compare]').waitFor({ timeout: 4000 });
      if ((await preset()) !== 'cobalt') await press(tile('cobalt'));
      check((await preset()) === 'cobalt', `${at}: a tap picks`);
      await p.locator('[data-theme-compare]').evaluate((el) => el.scrollIntoView({ block: 'center' })); await shot(p, `picked-${at}`);
      await press(p.locator('[data-theme-compare]').getByRole('button', { name: 'Compare' }));
      check((await preset()) === start, `${at}: Compare shows the one before`); check((await p.locator('[data-theme-line]').innerText()) === 'Showing Noevia Burgundy' && await p.locator('[data-theme-compare]').getByRole('button', { name: 'Show Midnight Cobalt' }).count() === 1, `${at}: and names it, and the button offers the way back`); await shot(p, `compare-${at}`);
      const m = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - document.documentElement.clientWidth, small: [...document.querySelectorAll('[data-theme-compare] button, .swatch')].map((b) => Math.round(b.getBoundingClientRect().height)).filter((x) => x < 44) }));
      check(m.side <= 0 && (!phone || m.small.length === 0), `${at}: fits (${JSON.stringify(m)})`);
      await press(p.locator('[data-theme-compare]').getByRole('button', { name: 'Undo' }));
      check((await preset()) === start, `${at}: Undo`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-theme-compare: all checks passed');
  process.exit(failed ? 1 : 0);
})();
