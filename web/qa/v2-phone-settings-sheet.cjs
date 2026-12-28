#!/usr/bin/env node
// Playwright check + pictures: Settings on a phone is a tab, a page above the bar; the page before it is kept. 390x844, 320x568, 844x390 turned, keyboard-short 390x460.
// A phone on its side and a tablet have the dialog. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-settings-sheet.cjs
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
const SHEET = '[data-settings-modal]';
const PAGE = '[data-settings-page]';
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, scheme] of [[390, 844, 'dark'], [390, 844, 'light'], [320, 568, 'dark']]) {
      const at = `${w}x${h}-${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
      await ctx.addInitScript((t) => localStorage.setItem('noevia.v2.theme', JSON.stringify(t)), scheme);
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`);
      await p.locator('[data-role="assistant"]').first().waitFor({ timeout: 15000 });
      const typed = 'A half-written message';
      await p.locator('textarea[aria-label="Message"]').fill(typed);
      const box = () => p.evaluate(() => { const m = document.querySelector('main').getBoundingClientRect(); const b = document.querySelector('nav[data-phone-tabs]')?.getBoundingClientRect(); return { x: Math.round(m.x), right: Math.round(m.right), bottom: Math.round(m.bottom), bar: b ? Math.round(b.top) : null, side: document.documentElement.scrollWidth - innerWidth, w: innerWidth }; });
      await p.locator('[data-phone-tab="settings"]').tap();
      await p.locator(PAGE).waitFor({ timeout: 8000 }); await p.locator('[data-settings-group-btn]').first().waitFor(); await p.waitForTimeout(500);
      const m = await box();
      check(m.x === 0 && m.right === m.w && m.bottom === m.bar && m.side <= 0 && await p.locator(SHEET).count() === 0, `${at}: a page edge to edge above the bar, not a sheet (${JSON.stringify(m)})`);
      check(await p.locator(`${PAGE} [data-settings-group-btn]`).count() === 6 && await p.locator('[data-phone-settings-links]').count() === 1, `${at}: six groups under the account, the models and the apps`);
      await shot(p, `list-${at}`);
      await p.locator('[data-settings-group-btn="appearance"]').tap(); await p.locator('[data-settings-back]').waitFor(); await p.waitForTimeout(400);
      const small = await p.evaluate(() => [...document.querySelectorAll('[data-settings-back]')].map((e) => e.getBoundingClientRect()).filter((r) => r.width < 44 || r.height < 44).length);
      check(small === 0, `${at}: Back is 44 px`);
      await shot(p, `group-${at}`);
      await p.locator('[data-settings-back]').tap(); await p.waitForTimeout(400);
      check(await p.locator(`${PAGE} [data-settings-group-btn]`).count() === 6, `${at}: Back goes to the groups`);
      await p.locator('[data-settings-search]').first().fill('backup'); await p.waitForTimeout(300);
      await p.setViewportSize({ width: w, height: Math.min(h, 460) }); await p.waitForTimeout(300);
      check(await p.locator('[data-settings-search]').first().isVisible(), `${at}: a keyboard leaves the search in view`); await shot(p, `search-short-${at}`);
      await p.setViewportSize({ width: w, height: h });
      if (w === 390) { await p.setViewportSize({ width: h, height: w }); await p.waitForTimeout(500); check(await p.locator('[data-settings-search]').first().inputValue() === 'backup', `${at}: turned, Settings stays open with what was typed`); await shot(p, `turned-${at}`); await p.setViewportSize({ width: w, height: h }); await p.waitForTimeout(400); }
      await p.locator('[data-settings-search]').first().fill('');
      await p.locator('[data-phone-tab="classic"]').tap(); await p.locator(PAGE).waitFor({ state: 'detached', timeout: 5000 });
      check(await p.evaluate(() => location.hash) === '#/chat/qa-c1' && await p.locator('textarea[aria-label="Message"]').inputValue() === typed, `${at}: the Chat tab is the same chat with the draft still there`);
      await p.goto(`${BASE}/ui-v2.html#/settings/privacy`); await p.reload(); await p.locator(PAGE).waitFor({ timeout: 15000 });
      check(await p.locator('[data-settings-back]').count() === 1, `${at}: a link opens its group`);
      await ctx.close();
    }
    // Real device names: layout-mode.js calls an iPad and an iPhone "mobile" at any width, which a narrow window alone never shows.
    const IPHONE = 'Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1';
    const IPAD = 'Mozilla/5.0 (iPad; CPU OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1';
    for (const [name, ua, w, h, insets, sheet] of [
      ['iPad on its side', IPAD, 1180, 820, { top: 24, bottom: 20, left: 0, right: 0 }, false],
      ['iPad upright', IPAD, 820, 1180, { top: 24, bottom: 20, left: 0, right: 0 }, false],
      ['iPhone on its side', IPHONE, 844, 390, { top: 0, bottom: 21, left: 47, right: 47 }, false],
      ['iPhone upright', IPHONE, 390, 844, { top: 47, bottom: 34, left: 0, right: 0 }, true],
    ]) {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, userAgent: ua, colorScheme: 'dark', deviceScaleFactor: 2, isMobile: true, hasTouch: true });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${name}: page error ${e.message}`));
      const cdp = await ctx.newCDPSession(p);
      await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets });
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.locator('[data-role="assistant"]').first().waitFor({ timeout: 15000 });
      await p.evaluate(() => { location.hash = '#/settings/appearance'; }); await p.locator(`${sheet ? PAGE : SHEET} h1`).waitFor({ timeout: 8000 }); await p.waitForTimeout(600);
      if (sheet) {
        const at = await p.evaluate(() => { const b = document.querySelector('[data-settings-back]').getBoundingClientRect(); return { top: Math.round(b.top), left: Math.round(b.left), h1: document.querySelector('[data-settings-page] h1').textContent }; });
        check(at.top >= insets.top && at.left >= insets.left && /Appearance/.test(at.h1), `${name}: the page, below the notch, named after its group (${JSON.stringify(at)})`);
        await shot(p, `device-${name.replace(/ /g, '-')}`); await ctx.close(); continue;
      }
      const m = await p.evaluate((sel) => { const box = (e) => { const r = e.getBoundingClientRect(); return { l: Math.round(r.left), t: Math.round(r.top), r: Math.round(r.right), b: Math.round(r.bottom) }; }; const d = document.querySelector(sel); return { layout: document.documentElement.dataset.layout, d: box(d), search: box(d.querySelector('[data-settings-search]')), close: box(d.querySelector('[data-slot="dialog-close"]')), title: d.querySelector('[data-slot="dialog-title"], h2').textContent }; }, SHEET);
      check(m.layout === 'mobile', `${name}: the page knows the device (${m.layout})`);
      const clear = m.search.l >= insets.left && m.close.r <= w - insets.right && m.close.t >= insets.top;
      check(m.d.l >= 24 && Math.abs(m.d.l - (w - m.d.r)) <= 1 && m.d.r - m.d.l <= 960 && m.d.b <= h && clear, `${name}: the centred dialog, clear of the notch (${JSON.stringify(m)})`);
      await shot(p, `device-${name.replace(/ /g, '-')}`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-phone-settings-sheet: all checks passed');
  process.exit(failed ? 1 : 0);
})();
