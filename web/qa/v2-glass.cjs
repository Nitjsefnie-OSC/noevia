#!/usr/bin/env node
// Playwright check + pictures of the glass recipe (.nv-glass): Settings over a chat (1440x900, 1280x800), and on a phone (390x844, 667x375 touch) the
// engine sheet, the model sheet and the tools sheet; dark, true black and light, and one bright picture behind. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-glass.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const BEFORE = process.env.QA_BEFORE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (BEFORE) return; if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone, theme, bright] of [[1440, 900, false, 'black'], [1280, 800, false, 'dark'], [1440, 900, false, 'light'], [1440, 900, false, 'black', true], [390, 844, true, 'black'], [390, 844, true, 'light'], [390, 844, true, 'black', true], [667, 375, true, 'black']]) {
      const at = `${w}-${theme}${bright ? '-bright' : ''}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      const press = (l) => (phone ? l.tap() : l.click());
      const dress = () => p.evaluate(([t, b]) => {
        const d = document.documentElement.dataset; d.theme = t === 'light' ? 'light' : 'dark'; if (t === 'black') d.oled = 'on'; else delete d.oled;
        d.transparency = 'little'; // an extra since Dec 24, 2026: Off is how it is drawn
        delete d.glass; // a software-drawn browser is slow; the pictures show the glass
        const answer = document.querySelectorAll('[data-role="assistant"]'); const last = answer[answer.length - 1];
        if (b && last && !document.getElementById('qa-bright')) { const i = document.createElement('div'); i.id = 'qa-bright'; i.setAttribute('style', 'height:520px;border-radius:14px;margin:12px 0;background:linear-gradient(#73abc8,#ffe2ac 45%,#fff)'); last.append(i); }
      }, [theme, bright]);
      const glassy = async (sel, what) => {
        await dress(); await p.waitForTimeout(400);
        const m = await p.locator(sel).first().evaluate((el) => { const c = getComputedStyle(el); const b = el.getBoundingClientRect(); const was = document.documentElement.dataset.glass; const see = { filter: c.backdropFilter, bg: c.backgroundColor }; document.documentElement.dataset.glass = 'solid'; const c2 = getComputedStyle(el); const solid = { filter: c2.backdropFilter, bg: c2.backgroundColor }; if (was) document.documentElement.dataset.glass = was; else delete document.documentElement.dataset.glass; return { see, solid, side: document.documentElement.scrollWidth - document.documentElement.clientWidth, in: b.left >= -1 && b.right <= innerWidth + 1 && b.top >= -1 && b.bottom <= innerHeight + 1 }; });
        check(/blur\(26px\)/.test(m.see.filter) && /\/ 0?\.\d+\)|rgba/.test(m.see.bg), `${at} ${what}: see-through (${JSON.stringify(m.see)})`);
        check(m.solid.filter === 'none' && !/\/ 0?\.\d+\)|rgba/.test(m.solid.bg), `${at} ${what}: solid when the device is slow (${JSON.stringify(m.solid)})`);
        check(m.side <= 0 && m.in, `${at} ${what}: on the screen, nothing sideways`);
      };
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`);
      await p.locator('[data-role="assistant"]').first().waitFor({ state: 'visible', timeout: 15000 });
      await dress();
      if (!phone) {
        for (const page of ['account', 'appearance', 'providers', 'engine']) {
          await p.evaluate((x) => { window.location.hash = `#/settings/${x}`; }, page);
          await p.locator('[data-settings-modal] h1').waitFor({ state: 'visible', timeout: 15000 });
          await p.waitForTimeout(500);
          if (BEFORE) await dress(); else await glassy('[data-settings-modal]', `Settings, ${page}`);
          if (!BEFORE && page === 'providers') {
            const m = await p.evaluate(() => { const box = (s) => document.querySelector(s)?.getBoundingClientRect(); const list = box('.ai-providers-list'); const detail = box('.ai-providers-detail'); const panel = box('[data-settings-modal]'); const rows = [...document.querySelectorAll('.ai-providers-scroll [role="listitem"], .ai-providers-scroll [role="switch"]')].map((e) => e.getBoundingClientRect()); const view = box('.ai-providers-scroll'); return { beside: detail.left >= list.right - 2, rows: rows.length, hidden: rows.filter((r) => r.bottom > view.bottom + 1 || r.top < view.top - 1).length, inPanel: list.bottom <= panel.bottom }; });
            const cut = await p.locator('[data-pm-status]').evaluateAll((els) => els.filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent));
            check(cut.length === 0, `${at} Providers: every status can be read in full (${cut.join('; ')})`);
            check(m.beside && m.rows > 3 && m.hidden === 0 && m.inPanel, `${at} Providers: the list stands beside the details with every row in view (${JSON.stringify(m)})`);
          }
          if (!BEFORE && page === 'engine') {
            const m = await p.evaluate(() => { const card = document.querySelector('[data-settings-modal] .grid-cols-telemetry, [data-settings-modal] [class*="grid-cols-telemetry"]'); const edge = card?.getBoundingClientRect().right ?? 0; const jump = getComputedStyle(document.querySelector('[data-engine-jump]')); return { card: !!card, over: card ? [...card.querySelectorAll('span, p')].filter((e) => e.getBoundingClientRect().right > edge - 8 || e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== 'inline').map((e) => e.textContent).slice(0, 3) : [], strip: jump.position + ' ' + jump.backgroundColor }; });
            check(m.card && m.over.length === 0 && /^static rgba\(0, 0, 0, 0\)$/.test(m.strip), `${at} Models: the readings fit their card and the chips have no box of their own (${JSON.stringify(m)})`);
          }
          await shot(p, `settings-${page}-${at}`);
        }
      } else {
        await press(p.locator('main [data-engine-entry] button').first()); await p.locator('[data-engine-drawer]').waitFor({ state: 'visible' });
        if (BEFORE) await dress(); else await glassy('[data-slot="drawer-content"]', 'the engine'); await shot(p, `engine-${at}`);
        await p.keyboard.press('Escape'); await p.locator('[data-engine-drawer]').waitFor({ state: 'detached', timeout: 5000 });
        const model = p.locator('button[aria-label^="Model "]:visible').first();
        if (await model.count()) {
          await press(model);
          const sheet = p.locator('[data-slot="drawer-content"]').first();
          if (await sheet.waitFor({ state: 'visible', timeout: 4000 }).then(() => true, () => false)) { if (BEFORE) await dress(); else await glassy('[data-slot="drawer-content"]', 'a sheet from the message box'); await shot(p, `sheet-${at}`); }
        }
      }
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-glass: all checks passed');
  process.exit(failed ? 1 : 0);
})();
