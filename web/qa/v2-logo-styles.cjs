#!/usr/bin/env node
// Playwright check + pictures of the logo styles: which drawing the browser really paints at each place, in light and dark, in both styles; the choice; the sign-in page. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-logo-styles.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const ASSETS = path.join(__dirname, '..', 'src', 'v2', 'assets', 'logo');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };
const bare = (s) => s.replace(/\s+/g, ' ').replace(/["']/g, "'").trim();

/** Every logo in view: its size, and the text of the file it paints. */
const painted = (p) => p.evaluate(async () => Promise.all([...document.querySelectorAll('.nv-logo')].filter((el) => el.getBoundingClientRect().width > 0).map(async (el) => {
  const url = /url\("(.+)"\)/.exec(getComputedStyle(el, '::before').backgroundImage)?.[1];
  const { width, height } = el.getBoundingClientRect();
  return { width, height, look: el.dataset.logo, svg: url ? await fetch(url.replace(/\\"/g, '"')).then((r) => r.text(), () => decodeURIComponent(url.slice(url.indexOf(',') + 1))) : '' };
})));

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const right = async (p, style, mode, where) => {
    const all = await painted(p);
    check(all.length > 0, `${where}: a logo is there (${all.map((l) => Math.round(l.width)).join(', ')} px)`);
    for (const l of all) {
      const size = l.width >= 90 ? 'large' : l.width >= 40 ? '48' : l.width >= 28 ? '32' : l.width >= 20 ? '24' : '16';
      const want = fs.readFileSync(path.join(ASSETS, l.look || style, `${size}-${mode}.svg`), 'utf8');
      check(l.width === l.height && bare(l.svg) === bare(want), `${where}: ${Math.round(l.width)} px paints ${l.look || style}/${size}-${mode}`);
    }
  };
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[1440, 900, false], [390, 844, true]]) for (const mode of ['dark', 'light']) for (const style of ['planet', 'phases']) {
      const at = `${w}-${mode}-${style}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: mode, deviceScaleFactor: 2, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.addInitScript((m) => { localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); }, mode);
      const p = await ctx.newPage();
      const press = (l) => (phone ? l.tap() : l.click());
      const bad = []; p.on('pageerror', (e) => bad.push(e.message)); p.on('response', (r) => { if (/logo|icon|manifest/.test(r.url()) && r.status() >= 400) bad.push(r.url()); });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
      const choice = p.locator(`[data-logo-choice="${style}"]`);
      await choice.waitFor({ timeout: 15000 });
      await press(choice);
      check(await choice.getAttribute('aria-pressed') === 'true', `${at}: chosen`);
      await choice.evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} settings`);
      const fit = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - document.documentElement.clientWidth, low: [...document.querySelectorAll('[data-logo-choice]')].map((b) => b.getBoundingClientRect().height).filter((x) => x < 44) }));
      check(fit.side <= 0 && fit.low.length === 0, `${at}: the choice fits (${JSON.stringify(fit)})`);
      await shot(p, `settings-${at}`);
      for (const [name, hash] of [['chat', '#/chat'], ['agents', '#/agents'], ['diary', '#/diary']]) {
        await p.goto(`${BASE}/ui-v2.html?again=${name}${hash}`); await p.locator('.nv-logo').first().waitFor({ timeout: 15000 }).catch(() => undefined); await p.waitForTimeout(700);
        if (name === 'chat' || await p.locator('.nv-logo').count()) await right(p, style, mode, `${at} ${name}`);
        await shot(p, `${name}-${at}`);
      }
      if (phone) { await press(p.locator('main [data-menu-button]').first()); await p.locator('[data-brand-home] .nv-logo').waitFor({ timeout: 4000 }); await p.waitForTimeout(400); await right(p, style, mode, `${at} menu`);
        const head = await p.evaluate(() => ({ sign: document.querySelector('[data-brand-home] .nv-logo').getBoundingClientRect().width, bar: document.querySelector('.phone-menu-head').getBoundingClientRect().height, tallest: Math.max(...[...document.querySelectorAll('.phone-menu-head .icon-btn')].map((b) => b.getBoundingClientRect().height)) }));
        check(head.sign === 32 && head.tallest === 44 && head.bar <= 64, `${at}: the sign in the header is 32 px and doesn't make the bar higher (${JSON.stringify(head)})`); await shot(p, `menu-${at}`); }
      const links = await p.evaluate(() => [...document.querySelectorAll('link[rel="icon"], link[rel="apple-touch-icon"], link[rel="manifest"]')].map((l) => l.href));
      check(links.length === 4 && links.every((l) => l.includes(`/logo/${style}/`) && /\?v=/.test(l)), `${at}: tab icon, home-screen icon and manifest are of this style, with the version`);
      const got = await Promise.all(links.map(async (l) => (await ctx.request.get(l)).status()));
      check(got.every((s) => s === 200), `${at}: and all are served (${got.join(' ')})`);
      // The loading screen: the session's answer is held back.
      let go; const held = new Promise((r) => { go = r; });
      await p.route('**/api/auth/session*', async (route) => { await held; await route.continue().catch(() => undefined); });
      await p.goto(`${BASE}/ui-v2.html?wait=1`, { waitUntil: 'commit' }); await p.locator('.nv-mark-pulse').waitFor({ timeout: 10000 }); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} loading`); await shot(p, `loading-${at}`); go(); await p.unroute('**/api/auth/session*');
      await ctx.request.post(`${BASE}/api/auth/logout`, { data: {} });
      await p.goto(`${BASE}/ui-v2.html?out=1`); await p.locator('form, button').first().waitFor({ timeout: 10000 }); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} sign-in`); await shot(p, `signin-${at}`);
      check(bad.length === 0, `${at}: no errors ${bad.slice(0, 3).join(' | ')}`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-logo-styles: all checks passed');
  process.exit(failed ? 1 : 0);
})();
