#!/usr/bin/env node
// Playwright check + pictures of Settings > Appearance: five groups, one open at a time, on a phone (390) and beside each other on a computer (1280), dark and light,
// in English and German (long words). Also: what Transparency does to the Settings sheet is really there. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-appearance-page.cjs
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
const GROUPS = ['themes', 'colors', 'fonts', 'shape', 'transparency'];
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const file = (n) => path.join(SHOTS, `${n}.png`);
const shot = async (p, n) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: file(n) }); };
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[390, 844, true], [1280, 800, false]]) for (const mode of ['dark', 'light']) for (const locale of mode === 'dark' ? ['en-US', 'de-DE'] : ['en-US']) {
      const at = `${w}-${mode}-${locale}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, locale, colorScheme: mode, deviceScaleFactor: phone ? 2 : 1.5, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      await p.addInitScript(([m, a]) => { if (sessionStorage.getItem('qa-set')) return; sessionStorage.setItem('qa-set', '1'); localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); }, [mode, { preset: mode === 'dark' ? 'cobalt' : 'burgundy' }]);
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`); await p.locator('[data-appearance-page]').waitFor({ timeout: 15000 }); await p.waitForTimeout(500);
      const press = (l) => (phone ? l.tap() : l.click()); const row = (g) => p.locator(`[data-ap="${g}"] h3 button`);
      const openNow = () => p.locator('[data-ap] .ap-panel:not([hidden])').evaluateAll((e) => e.map((x) => x.closest('[data-ap]').dataset.ap));
      const fits = async (g) => {
        const m = await p.evaluate(() => { const page = document.querySelector('[data-appearance-page]'); const box = page.getBoundingClientRect(); const all = [...page.querySelectorAll('button, input, [role="switch"]')].filter((e) => e.offsetParent); return { side: document.documentElement.scrollWidth - document.documentElement.clientWidth, out: all.filter((e) => e.getBoundingClientRect().right > box.right + 1.5).length, low: all.map((e) => { const r = e.getBoundingClientRect(); const l = e.closest('.ap-line'); return { n: e.getAttribute('aria-label') ?? e.textContent, h: Math.round(l ? l.getBoundingClientRect().height : r.height) }; }).filter((x) => x.h < 44), cut: [...page.querySelectorAll('.ap-name, .ap-three span')].filter((e) => e.offsetParent && e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent) }; });
        check(m.side <= 0 && m.out === 0 && m.cut.length === 0 && (!phone || m.low.length === 0), `${at}, ${g}: fits, and big enough to tap (${JSON.stringify(m)})`);
      };
      check(JSON.stringify(await openNow()) === '["themes"]', `${at}: opens on Themes`);
      { const own = await p.locator('.swatch i').evaluateAll((e) => e.map((x) => [x.dataset.preset, getComputedStyle(x).getPropertyValue('--accent').trim()])); const want = mode === 'dark' ? '#df7b90' : '#881f38'; check(own.length === 10 && new Set(own.map((x) => x[1])).size === 10 && own[0][1] === want, `${at}: ten little pictures, ten accents, Burgundy's its own (${own[0]})`); }
      for (const g of GROUPS) {
        if (g !== 'themes') await press(row(g)); await p.waitForTimeout(g === 'fonts' ? 700 : 260);
        check(JSON.stringify(await openNow()) === JSON.stringify([g]), `${at}: only ${g} is open`);
        await fits(g); await p.locator('[data-appearance-page]').evaluate((el) => el.scrollIntoView({ block: 'start' })); await shot(p, `${g}-${at}`);
        if (!phone) { const b = await p.evaluate((x) => { const a = document.querySelector('[data-ap="themes"] h3').getBoundingClientRect(); const c = document.querySelector(`[data-ap="${x}"] .ap-panel`).getBoundingClientRect(); return [Math.round(a.right), Math.round(c.left), Math.round(c.top - a.top)]; }, g); check(b[1] > b[0] && Math.abs(b[2]) <= 4, `${at}: ${g} stands beside the list (${b})`); }
      }
      if (phone) {
        check((await p.locator('[data-settings-section]').count()) === 1, `${at}: nothing beside the five groups`);
      }
      if (phone) { await press(row('transparency')); await p.waitForTimeout(260); check((await openNow()).length === 0, `${at}: all closed`); await fits('all closed'); await shot(p, `closed-${at}`); }
      else if (locale === 'en-US') {
        // The Settings panel itself is glass: what the choice does is seen at once.
        const glass = () => p.evaluate(() => { const e = document.querySelector('.nv-glass'); if (!e) return null; const c = getComputedStyle(e); return { filter: c.backdropFilter, alpha: Number((/\/ ([\d.]+)\)$/.exec(c.backgroundColor) ?? [0, '1'])[1]) }; });
        const pick = async (k) => { await press(p.locator(`[data-transparency-choice="${k}"]`)); await p.waitForTimeout(260); return glass(); };
        const off = await pick('off'); const more = await pick('more'); await shot(p, `more-${at}`); const little = await pick('little');
        check(off && off.filter === 'none' && off.alpha === 1, `${at}: Off is solid (${JSON.stringify(off)})`);
        check(more && little && more.alpha < little.alpha && little.alpha < 1, `${at}: More lets more through than A little (${more?.alpha} < ${little?.alpha})`);
      }
      if (locale === 'en-US') {
        await p.locator('[data-ap="colors"] h3 button').evaluate((b) => { if (b.getAttribute('aria-expanded') !== 'true') b.click(); }); await p.locator('[data-ap="colors"] .ap-hex').nth(3).fill('#33aa55'); await p.waitForTimeout(250);
        check((await p.locator('[data-ap-value="colors"]').textContent()) === 'Your own', `${at}: one's own colour is said`);
        if (!phone) {
          const g = await p.evaluate(() => { const c = getComputedStyle(document.querySelector('.nv-glass')); return { filter: c.backdropFilter, alpha: Number((/\/ ([\d.]+)\)$/.exec(c.backgroundColor) ?? [0, '1'])[1]) }; });
          check(g.filter !== 'none' && g.alpha < 0.91, `${at}: and the glass works with it (${JSON.stringify(g)})`);
          await p.locator('[data-settings-search]:visible').first().fill('corners'); await p.locator('[data-settings-page-btn="appearance"]').click(); await p.waitForTimeout(250);
          check(JSON.stringify(await openNow()) === '["shape"]', `${at}: searching "corners" opens Shape`);
          await p.locator('[data-settings-search]:visible').first().fill(''); await p.locator('[data-ap="colors"] h3 button').click(); await p.waitForTimeout(200);
        } await shot(p, `own-${at}`);
        await press(p.locator('[data-colors-back]')); check((await p.locator('[data-ap-value="colors"]').textContent()) === 'From the theme', `${at}: and back`);
        if (!phone) { // a change that sets the page but no accent: its words are too pale for glass over the theme's accent as well, and the row says it is solid
          const q = await p.context().newPage(); await q.addInitScript((m) => localStorage.setItem('noevia.v2.mods', m), JSON.stringify([{ id: 'qa-pale', name: 'Pale', version: '1.0.0', enabled: true, theme: { bg: '#002b36', surface: '#073642', text: '#839496' } }]));
          await q.goto(p.url()); const row = q.locator('[data-ap-value="transparency"]'); await row.waitFor({ timeout: 15000 }); await q.waitForTimeout(300);
          const said = await row.textContent(); const solid = await q.evaluate(() => { const c = getComputedStyle(document.querySelector('.nv-glass')); return c.backdropFilter === 'none' && !/\/ /.test(c.backgroundColor); });
          check(/^Off with your own colou?rs$/.test(said) && solid, `${at}: under a pale change the glass is solid and says so (${said}, ${solid})`); await q.close(); await p.evaluate(() => localStorage.removeItem('noevia.v2.mods'));
        }
      }
      if (phone && locale === 'en-US') {
        await p.goto(`${BASE}/ui-v2.html#/settings`); await p.reload(); await p.locator('[data-settings-page-btn="layout"]').waitFor({ timeout: 10000 }); await p.waitForTimeout(400); await shot(p, `list-${at}`);
        for (const page of ['layout', 'mods']) {
          await p.goto(`${BASE}/ui-v2.html#/settings`); await p.locator(`[data-settings-page-btn="${page}"]`).tap(); await p.locator(`[data-settings-section="${page}"]`).waitFor({ timeout: 10000 }); await p.waitForTimeout(500);
          const own = await p.evaluate((x) => ({ others: ['appearance', 'layout', 'mods'].filter((y) => y !== x && document.querySelector(`[data-settings-section="${y}"]`)), five: !!document.querySelector('[data-appearance-page]'), side: document.documentElement.scrollWidth - document.documentElement.clientWidth, title: Math.round(document.querySelector('.sbody h1').getBoundingClientRect().top) }), page);
          check(own.others.length === 0 && !own.five && own.side <= 0 && own.title >= 44, `${at}: ${page} has a page of its own, and opens on its title (${JSON.stringify(own)})`); await shot(p, `${page}-${at}`);
          await p.locator('[data-settings-back]').tap(); await p.locator('[data-settings-page-btn="mods"]').waitFor({ timeout: 8000 }); check(true, `${at}: and Back leads to the list`);
        }
      }
      await ctx.close();
    }
    if (SHOTS) {
      const img = (n) => `<img src="data:image/png;base64,${fs.readFileSync(file(n)).toString('base64')}">`;
      const page = await browser.newPage({ viewport: { width: 4 * 406 + 16, height: 800 }, deviceScaleFactor: 1.5 });
      await page.setContent(`<style>body{margin:0;padding:16px;background:#666;display:flex;flex-wrap:wrap;gap:16px;width:${4 * 406}px}.p img{width:390px;border-radius:14px;display:block}.c img{width:804px;border-radius:14px;display:block}div{display:contents}</style><div class="p">${['themes', 'closed', 'colors', 'fonts', 'shape', 'transparency'].map((g) => img(`${g}-390-dark-en-US`)).join('')}${img('themes-390-light-en-US')}${img('themes-390-dark-de-DE')}${img('list-390-dark-en-US')}${img('layout-390-dark-en-US')}${img('mods-390-dark-en-US')}${img('own-390-dark-en-US')}</div><div class="c">${img('themes-1280-dark-en-US')}${img('themes-1280-light-en-US')}${img('fonts-1280-dark-en-US')}${img('transparency-1280-dark-en-US')}</div>`);
      await page.screenshot({ path: file('SHEET-page'), fullPage: true }); await page.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-appearance-page: all checks passed');
  process.exit(failed ? 1 : 0);
})();
