#!/usr/bin/env node
// Playwright check + pictures: ten themes, ten looks. Clicks every theme in Settings and reads what is really painted: with nothing else, with a change (mod) that
// sets the accent, one that sets the page, and own colours; dark, light and system; after a reload. Then one sheet with all ten side by side. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-themes.cjs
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
const TEN = [['burgundy', 'Noevia Burgundy'], ['cobalt', 'Midnight Cobalt'], ['terracotta', 'Warm Terracotta'], ['pine', 'Forest Pine'], ['slate', 'Nordic Slate'], ['violet', 'Obsidian Violet'], ['espresso', 'Dark Espresso'], ['rose', 'Rose Quartz'], ['graphite', 'Mono Graphite'], ['matcha', 'Matcha Paper']];
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const file = (name) => path.join(SHOTS, `${name}.png`);
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: file(name) }); };
const TALK = [{ role: 'user', content: 'Is there life on a balcony with no sun?' }, { role: 'assistant', content: 'Plenty. Ferns love it, ivy doesn\'t mind, and **mint** will try to take over.\n\n> Two ferns, one pot, wider than deep.\n\nI put the list in `balcony.md`.' }, { role: 'user', content: 'And in winter?' }];
const PENDING = [{ id: 'qa-ap-1', kind: 'write', card: { id: 'qa-ap-1', name: 'write_file', targetKind: 'drive', target: 'Home/balcony.md', args: JSON.stringify({ path: 'Home/balcony.md', content: 'Two ferns, one ivy.' }) } }];
const mod = (name, theme) => [{ id: `m-${name}`, name, version: '1.0.0', enabled: true, theme }];
const CASES = {
  nothing: {}, 'an accent change': { mods: mod('Sea', { accent: '#00aaff' }) }, 'a page change': { mods: mod('Paper', { bg: '#faf8f4', surface: '#f0ece3', text: '#1f1d1a', accent: '#8c2d4a' }) },
  'own colours': { appearance: { custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' }, trueBlack: false } },
};
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const context = async (w, h, phone, scheme) => { const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) }); await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } }); return ctx; };
  const start = (p, theme, appearance, mods) => p.addInitScript(([t, a, m]) => { if (sessionStorage.getItem('qa-set')) return; sessionStorage.setItem('qa-set', '1'); localStorage.setItem('noevia.v2.theme', JSON.stringify(t)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); localStorage.setItem('noevia.v2.mods', JSON.stringify(m)); }, [theme, appearance ?? {}, mods ?? []]);
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    // The pictures first.
    for (const mode of ['dark', 'light']) for (const [w, h, phone] of [[390, 844, true], [1440, 900, false]]) {
      const ctx = await context(w, h, phone, mode);
      for (const [preset, label] of TEN) {
        const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${preset}: page error ${e.message}`));
        await start(p, mode, { preset });
        let pending = []; await p.route(/\/api\/tool-approvals(\?|\/|$)/, (route) => route.fulfill({ json: { pending } }));
        await p.route(/\/api\/chats\/qa-c1\/history/, (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history: TALK, revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));
        await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.getByText('Ferns love it').waitFor({ timeout: 15000 });
        await p.locator('.composer textarea').fill('Which one first?'); await p.waitForTimeout(350);
        const m = await p.evaluate(() => ({ page: getComputedStyle(document.querySelector('.run-foot') ?? document.body).backgroundColor, side: document.documentElement.scrollWidth - document.documentElement.clientWidth }));
        if (mode === 'dark') check(m.page === 'rgb(0, 0, 0)', `${preset}-${w}: the page is true black (${m.page})`);
        check(m.side <= 0, `${preset}-${w}-${mode}: nothing sideways`);
        const own = await p.evaluate(() => { const x = document.createElement('i'); x.style.color = 'var(--bubble)'; document.body.append(x); const c = getComputedStyle(x).color; x.remove(); return [getComputedStyle(document.querySelector('.msg-u')).backgroundColor, c]; }); check(own[0] === own[1], `${preset}-${w}-${mode}: his own message carries the theme (${own[0]})`);
        await shot(p, `chat-${preset}-${w}-${mode}`);
        if (phone || preset === 'burgundy' || preset === 'espresso') {
          await p.goto(`${BASE}/ui-v2.html#/settings/appearance`); await p.locator('.preset-grid').waitFor({ timeout: 15000 }); await p.locator('.preset-grid').evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(350); await shot(p, `settings-${preset}-${w}-${mode}`);
        }
        if (phone && (preset === 'espresso' || preset === 'terracotta')) { pending = PENDING; await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.reload(); await p.locator('[data-approval="open"]').first().waitFor({ timeout: 15000 }); await p.waitForTimeout(350); await shot(p, `approval-${preset}-${w}-${mode}`); }
        await p.close(); void label;
      }
      await ctx.close();
    }
    if (SHOTS) for (const [name, w, wide] of [['TEN', 390, 390], ['TEN-computer', 1440, 720]]) for (const mode of ['dark', 'light']) {
      const cols = w === 390 ? 5 : 2; const img = (n) => `data:image/png;base64,${fs.readFileSync(file(n)).toString('base64')}`;
      const page = await browser.newPage({ viewport: { width: cols * (wide + 18) + 18, height: 900 }, deviceScaleFactor: w === 390 ? 1.5 : 1.4 });
      await page.setContent(`<style>body{margin:0;padding:18px;background:${mode === 'dark' ? '#4a4a4a' : '#8a8a8a'};display:grid;grid-template-columns:repeat(${cols},${wide}px);gap:18px;font:600 20px sans-serif;color:#fff}img{width:${wide}px;border-radius:14px;display:block;margin-top:8px}</style>${TEN.map(([id, label]) => `<div>${label}<img src="${img(`chat-${id}-${w}-${mode}`)}"></div>`).join('')}`);
      await page.screenshot({ path: file(`SHEET-${name}-${mode}`), fullPage: true }); await page.close();
    }
    // What a click paints.
    const painted = (p) => p.evaluate(() => { const cs = getComputedStyle(document.documentElement); const el = (q, k) => getComputedStyle(document.querySelector(q))[k]; const v = (k) => { const x = document.createElement('i'); x.style.color = `var(--${k})`; document.body.append(x); const c = getComputedStyle(x).color; x.remove(); return c; }; void cs; return { card: v('surface'), line: v('border'), message: v('bubble'), accent: v('accent'), text: v('text'), dot: document.documentElement.dataset.preset ?? 'burgundy' }; });
    for (const theme of ['dark', 'light', 'system']) for (const [name, c] of Object.entries(CASES)) {
      const ctx = await context(390, 844, true, theme === 'light' ? 'light' : 'dark'); const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${name}: page error ${e.message}`));
      await start(p, theme, { preset: 'slate', ...c.appearance }, c.mods);
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`); await p.locator('.preset-grid').waitFor({ timeout: 15000 });
      const says = p.locator('[data-theme-mod]'); const at = `${theme}, ${name}`;
      check((await says.count()) === (c.mods ? 1 : 0), `${at}: ${c.mods ? `"${await says.innerText().catch(() => '')}"` : 'no line about a change'}`);
      if (c.mods && theme === 'dark') { await says.evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(200); await shot(p, `line-${name.replace(/ /g, '-')}`); }
      const looks = [];
      for (const [id] of TEN) { await p.locator(`.swatch:has(i[data-preset="${id}"])`).tap(); await p.waitForTimeout(260); looks.push(await painted(p)); }
      for (const k of ['card', 'line', 'message', 'accent']) check(new Set(looks.map((l) => l[k])).size === 10, `${at}: ten themes, ten kinds of ${k}`);
      check(looks.every((l, i) => l.dot === TEN[i][0]), `${at}: each is the one that was tapped`);
      await p.reload(); await p.locator('.preset-grid').waitFor({ timeout: 15000 }); await p.waitForTimeout(300);
      const after = await painted(p); check(JSON.stringify(after) === JSON.stringify(looks[9]), `${at}: the same after a reload`);
      if (c.mods) {
        await p.goto(`${BASE}/ui-v2.html#/settings/mods`); const row = p.locator('[data-mods-colors-off]'); await row.waitFor({ timeout: 8000 });
        check((await p.locator('[data-mods-item]').count()) === 1, `${at}: the change is still there`);
        const b = await p.locator('[data-mods-colors-on]').boundingBox(); check(b.height >= 44, `${at}: "Use its colors" is ${Math.round(b.height)}px high`);
      }
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-themes: all checks passed');
  process.exit(failed ? 1 : 0);
})();
