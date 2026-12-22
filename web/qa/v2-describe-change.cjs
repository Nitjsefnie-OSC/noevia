#!/usr/bin/env node
// Settings > Mods > "Describe a change" against the stub's pretend model: ask, see, keep, undo; unreadable colours are moved; each refusal has words; nothing is
// cut or runs past the page at four sizes and in three languages.
//   npm run build && QA_SHOTS=<dir> node qa/v2-describe-change.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const freePort = () => new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => r(port)); }); });
(async () => {
  const port = await freePort(); const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  const shot = async (p, n) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `describe-${n}.png`) }); } };
  try {
    for (const [lang, scheme, w, h] of [['en-GB', 'dark', 1440, 900], ['en-GB', 'light', 1440, 900], ['en-GB', 'dark', 390, 844], ['en-GB', 'light', 390, 844], ['de-DE', 'dark', 1024, 768], ['de-DE', 'dark', 320, 568], ['fr-FR', 'dark', 390, 844]]) {
      const phone = w < 768; const name = `${w}-${lang}-${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, locale: lang, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await ctx.addInitScript((v) => { if (!localStorage.getItem('noevia.v2.theme')) localStorage.setItem('noevia.v2.theme', JSON.stringify(v)); }, scheme); const p = await ctx.newPage(); const errors = []; p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(`${base}/ui-v2.html#/settings/mods`);
      const box = p.locator('[data-mods-describe]'); await box.waitFor({ timeout: 20000 }); await box.scrollIntoViewIfNeeded(); await p.waitForTimeout(600);
      const fits = async (what) => { const out = await p.evaluate(() => { const s = document.querySelector('[data-mods-describe]'); const r = s.getBoundingClientRect(); return [...s.querySelectorAll('*')].filter((e) => { const b = e.getBoundingClientRect(); const card = e.tagName === 'text' && e.closest('svg').getBoundingClientRect(); if (card) return b.right > card.right - 8; return b.width > 0 && !e.closest('svg') && (b.right > r.right + 1 || b.left < r.left - 1); }).map((e) => e.outerHTML.slice(0, 80)); }); check(out.length === 0, `${name} ${what}: everything inside ${JSON.stringify(out)}`); };
      const say = async (words) => { await p.locator('[data-mods-describe-text]').fill(words); await p.locator('[data-mods-describe-show]').click(); };
      const bg = () => p.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--bg').trim());
      await shot(p, `${name}-1-empty`); await fits('empty');
      const before = await bg();
      const bar = () => p.evaluate(() => document.querySelector('meta[name="theme-color"]')?.content);
      const barBefore = await bar(); const sent = []; p.on('request', (r) => { if (r.url().endsWith('/api/mods/describe')) sent.push(JSON.parse(r.postData())); });
      await say('a deep sea look with round corners');
      await p.locator('[data-mods-described]').waitFor(); await p.locator('[data-mods-described-keep]').scrollIntoViewIfNeeded(); await p.waitForTimeout(300);
      check(await bg() === before, `${name}: nothing changes before Keep`);
      await shot(p, `${name}-2-look`); await fits('the look');
      const small = await p.evaluate(() => [...document.querySelectorAll('[data-mods-describe] button')].map((b) => b.getBoundingClientRect()).filter((b) => b.height < 43.5).length);
      check(small === 0, `${name}: buttons are at least 44 px high (${small} smaller)`);
      await p.locator('[data-mods-described-keep]').click(); await p.waitForTimeout(500);
      check(await bg() === '#04141f', `${name}: Keep applies it (${await bg()})`); await shot(p, `${name}-3-kept`);
      await p.locator('[data-mods-undo-btn]').click(); await p.waitForTimeout(400);
      check(await bg() === before, `${name}: Undo brings the old look back`);
      check(await bar() === barBefore, `${name}: the browser bar too (${barBefore}, ${await bar()})`);
      const six = (c) => (/^#[0-9a-f]{3}$/i.test(c) ? `#${[...c.slice(1)].map((d) => d + d).join('')}` : c).toLowerCase();
      const real = await p.evaluate(() => { const c = getComputedStyle(document.documentElement); return [c.getPropertyValue('--bg').trim(), c.getPropertyValue('--accent').trim()]; });
      check(sent[0] && sent[0].current.bg === six(real[0]) && sent[0].current.accent === six(real[1]), `${name}: the model is told the colours on the screen ${JSON.stringify(sent[0]?.current)} (${real})`);
      // Every line of text on the page, quiet ones included, against what is really behind it: a light look on the dark theme and the other way round.
      const worst = () => p.evaluate(() => {
        const cv = document.createElement('canvas'); cv.width = cv.height = 1; const cx = cv.getContext('2d', { willReadFrequently: true });
        const over = (layers) => { cx.clearRect(0, 0, 1, 1); for (const c of layers) { cx.fillStyle = c; cx.fillRect(0, 0, 1, 1); } return [...cx.getImageData(0, 0, 1, 1).data].slice(0, 3); };
        const lum = (c) => { const [r, g, b] = c.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
        const out = [];
        for (const e of document.querySelectorAll('[data-settings-page] :is(p,span,h2,h3,h4,label)')) {
          if (!e.textContent.trim() || e.children.length || e.closest('svg,[disabled],.sr-only') || !e.getClientRects().length) continue;
          const back = []; for (let x = e; x; x = x.parentElement) back.unshift(getComputedStyle(x).backgroundColor);
          const under = over(['white', ...back]), ink = over(['white', ...back, getComputedStyle(e).color]); const [a, b] = [lum(under), lum(ink)].sort((x, y) => y - x);
          out.push([Math.round((a + 0.05) / (b + 0.05) * 100) / 100, e.textContent.trim().slice(0, 40)]);
        }
        return out.sort((a, b) => a[0] - b[0]).slice(0, 3);
      });
      for (const words of ['paper look', 'deep sea']) {
        await say(words); await p.locator('[data-mods-described-keep]').click(); await p.waitForTimeout(500);
        const low = await worst(); check(low.length > 0 && low[0][0] >= 4.5, `${name}: after keeping "${words}" all text can be read ${JSON.stringify(low)}`);
        await shot(p, `${name}-7-${words.replace(' ', '-')}`); await p.locator('[data-mods-undo-btn]').click(); await p.waitForTimeout(300);
      }
      check(await bg() === before && !(await p.evaluate(() => 'custom' in document.documentElement.dataset)), `${name}: Undo leaves nothing of the look behind`);
      check(await bar() === barBefore, `${name}: nor in the browser bar (${await bar()})`);
      await say('unreadable greys'); await p.locator('[data-mods-described-adjusted]').waitFor(); await p.waitForTimeout(200); await shot(p, `${name}-4-adjusted`); await fits('the adjusted look');
      for (const words of ['busy', 'model', 'nothing', 'broken']) {
        await say(words); await p.waitForFunction(() => document.querySelector('[data-mods-describe-cancel]') === null && document.querySelector('[data-mods-describe-status]').textContent.trim() !== '');
        await fits(words); if (lang === 'en-GB' && scheme === 'dark') console.log(`INFO: ${name} ${words}: ${await p.locator('[data-mods-describe-status]').innerText()}`);
      }
      await shot(p, `${name}-5-refused`);
      await say('slow one'); await p.locator('[data-mods-describe-cancel]').waitFor(); await shot(p, `${name}-6-working`); await p.locator('[data-mods-describe-cancel]').click();
      check(await p.locator('[data-mods-describe-cancel]').count() === 0, `${name}: Cancel ends the wait`);
      check(errors.length === 0, `${name}: no page errors ${errors.join('; ')}`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: threw ${String(e.stack).slice(0, 700)}`); } finally { await browser.close(); child.kill(); }
  console.log(failed ? `FAILED: ${failed} check(s)` : 'ALL PASS'); process.exit(failed ? 1 : 0);
})();
