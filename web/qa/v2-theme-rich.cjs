#!/usr/bin/env node
// Playwright check + pictures of "Richer colors" on Cobalt, Pine and Terracotta: a chat, Settings and an approval card, without and with it, 390 and 1440,
// true black and light. With QA_SHOTS it also puts one before/after sheet per theme together. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-theme-rich.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const THEMES = [['cobalt', 'Midnight Cobalt'], ['pine', 'Forest Pine'], ['terracotta', 'Warm Terracotta']];
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const file = (name) => path.join(SHOTS, `${name}.png`);
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: file(name) }); };

const TALK = [
  { role: 'user', content: 'Plan a quiet Saturday for two by the lake.' },
  { role: 'assistant', content: 'Here is a slow one:\n\n1. **Morning.** Walk the north path before it fills up, about an hour.\n2. **Midday.** Lunch on the pier. Bring a blanket, the benches stay damp.\n3. **Afternoon.** Rent the small boat, or read in the shade.\n\n> Rain after four, so keep the boat first.\n\nShall I put it in a note?' },
  { role: 'user', content: 'Yes, and add what to pack.' },
  { role: 'assistant', content: 'Packed into three lines:\n\n- Blanket, water, sun cream\n- The `lake-map.pdf` from last time\n- A light rain jacket each' },
];
const PENDING = [{ id: 'qa-ap-1', kind: 'write', card: { id: 'qa-ap-1', name: 'write_file', targetKind: 'drive', target: 'Trips/lake-day.md', args: JSON.stringify({ path: 'Trips/lake-day.md', content: '# Lake day\n\nNorth path before ten.\nBoat first, rain after four.' }) } }];

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[390, 844, true], [1440, 900, false]]) for (const mode of ['dark', 'light']) {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: mode, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      for (const [preset, label] of THEMES) {
        const amber = [];
        for (const rich of [false, true]) {
          const at = `${preset}-${w}-${mode}-${rich ? 'after' : 'before'}`;
          const p = await ctx.newPage();
          p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
          await p.addInitScript(([m, a]) => { if (sessionStorage.getItem('qa-set')) return; sessionStorage.setItem('qa-set', '1'); localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); }, [mode, rich ? { preset, rich } : { preset }]);
          let pending = [];
          await p.route(/\/api\/tool-approvals(\?|\/|$)/, (route) => route.fulfill({ json: { pending } }));
          await p.route(/\/api\/chats\/qa-c1\/history/, (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history: TALK, revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));
          await p.route(/\/api\/chats\/qa-c2\/history/, (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history: [{ role: 'user', content: 'Save the lake plan for me, please.' }], revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));

          await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`);
          await p.getByText('Packed into three lines').waitFor({ timeout: 15000 });
          await p.locator('.composer textarea').fill('Great, save it as a note');
          await p.waitForTimeout(400);
          await shot(p, `chat-${at}`);
          const look = () => p.evaluate(() => {
            const c = document.querySelector('.composer'); const cs = getComputedStyle(c); const b = c.getBoundingClientRect(); const s = c.querySelector('[data-control="send"]')?.getBoundingClientRect();
            return { page: getComputedStyle(document.querySelector('.dock') ?? document.body).backgroundColor, box: cs.backgroundColor, glow: cs.backgroundImage, dx: s ? Math.abs(b.right - 30 - (s.left + s.width / 2)) : 99, dy: s ? Math.abs(b.bottom - 28 - (s.top + s.height / 2)) : 99, side: document.documentElement.scrollWidth - document.documentElement.clientWidth, rich: document.documentElement.dataset.rich ?? null };
          });
          const m = await look();
          check(m.rich === (rich ? preset : null), `${at}: ${rich ? 'richer' : 'as it was'}`);
          if (mode === 'dark') check(m.page === 'rgb(0, 0, 0)', `${at}: the page is true black (${m.page})`);
          const lit = rich && preset !== 'terracotta';
          check(/radial-gradient/.test(m.glow) === lit || (!lit && !/(0\.12|0\.08)/.test(m.glow)), `${at}: ${lit ? 'a glow behind Send' : 'no glow'}`);
          if (lit) {
            check(m.dx <= 5 && m.dy <= 5, `${at}: and Send is in the middle of it (${m.dx.toFixed(1)}, ${m.dy.toFixed(1)})`);
            const cdp = await ctx.newCDPSession(p);
            for (const [name, value] of [['prefers-reduced-transparency', 'reduce'], ['forced-colors', 'active']]) {
              await cdp.send('Emulation.setEmulatedMedia', { features: [{ name, value }] });
              check((await look()).glow === 'none', `${at}: none with ${name}`);
            }
            await cdp.send('Emulation.setEmulatedMedia', { features: [] });
            await p.locator('.composer textarea').fill('');
            check((await look()).glow === 'none', `${at}: out while there is nothing to send`);
            await p.locator('.composer textarea').fill('Great');
            await p.evaluate(() => document.querySelector('.composer [data-control="send"]').classList.add('stop'));
            check((await look()).glow === 'none', `${at}: out while Stop shows`);
            const face = () => p.evaluate(() => { const cs = getComputedStyle(document.querySelector('.composer .send.stop')); return `${cs.width} ${cs.backgroundClip}`; });
            const stop = await face();
            await p.evaluate(() => { const r = document.documentElement; r.dataset.was = r.dataset.rich; delete r.dataset.rich; });
            check(stop === await face(), `${at}: Stop is the size it always was (${stop})`);
            await p.evaluate(() => { const r = document.documentElement; r.dataset.rich = r.dataset.was; delete r.dataset.was; document.querySelector('.composer .send.stop').classList.remove('stop'); });
          }
          check(m.side <= 0, `${at}: nothing sideways`);

          pending = PENDING;
          await p.goto(`${BASE}/ui-v2.html#/chat/qa-c2`);
          const card = p.locator('[data-approval="open"]').first();
          await card.waitFor({ state: 'visible', timeout: 15000 });
          await p.waitForTimeout(400);
          await shot(p, `approval-${at}`);
          amber.push(await card.evaluate((el) => { const cs = getComputedStyle(el); return [cs.backgroundColor, cs.borderLeftColor, cs.color, ...[...el.querySelectorAll('button')].map((b) => getComputedStyle(b).backgroundColor + getComputedStyle(b).color)].join('|'); }));

          await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
          const sw = p.locator('[data-testid="settings-rich"]');
          await sw.waitFor({ state: 'visible', timeout: 15000 });
          check((await sw.getAttribute('aria-checked')) === String(rich), `${at}: the switch says so`);
          await p.locator('.preset-grid').evaluate((el, block) => el.scrollIntoView({ block }), phone ? 'start' : 'center');
          await p.waitForTimeout(400);
          await shot(p, `settings-${at}`);
          const hit = await sw.evaluate((el) => { const r = el.closest('[data-setting-row]').getBoundingClientRect(); return Math.round(r.height); });
          check(hit >= 44, `${at}: the row is ${hit}px high`);
          await (phone ? sw.tap() : sw.click());
          await p.waitForFunction((want) => (document.documentElement.dataset.rich ?? null) === want, rich ? null : preset, { timeout: 4000 }).then(() => check(true, `${at}: the switch switches`), () => check(false, `${at}: the switch switches`));
          await p.close();
        }
        check(amber[0] === amber[1], `${preset}-${w}-${mode}: the approval card is the same card (${label})`);
      }
      await ctx.close();
    }
    if (SHOTS) {
      // One tall picture for a phone: the lower part of the chat, today beside richer, three themes, dark and light.
      const img = (name) => `<div class="c"><img src="data:image/png;base64,${fs.readFileSync(file(name)).toString('base64')}"></div>`;
      const rows = THEMES.map(([id, label]) => `<h2>${label}</h2>${['dark', 'light'].map((m) => `<div class="r">${['before', 'after'].map((s) => img(`chat-${id}-390-${m}-${s}`)).join('')}</div>`).join('')}`).join('');
      const tall = await browser.newPage({ viewport: { width: 828, height: 1000 }, deviceScaleFactor: 2 });
      await tall.setContent(`<style>body{margin:0;padding:16px;background:#777;font:600 22px system-ui,sans-serif;color:#000}h2{font-size:30px;margin:28px 0 10px}.r{display:flex;gap:16px;margin-bottom:16px}.c{width:390px;height:470px;overflow:hidden;border-radius:14px;position:relative}.c img{width:390px;position:absolute;bottom:0}</style><div class="r"><div style="width:390px">Today</div><div>Richer colors</div></div>${rows}`);
      await tall.screenshot({ path: file('PHONE-SHEET'), fullPage: true });
      await tall.close();
      const pic = (name) => `data:image/png;base64,${fs.readFileSync(file(name)).toString('base64')}`;
      for (const [preset, label] of THEMES) {
        const cols = [['dark', 'before', 'Dark, today'], ['dark', 'after', 'Dark, richer'], ['light', 'before', 'Light, today'], ['light', 'after', 'Light, richer']];
        const row = (w, scene) => cols.map(([m, s]) => `<img class="w${w}" src="${pic(`${scene}-${preset}-${w}-${m}-${s}`)}">`).join('');
        const page = await browser.newPage({ viewport: { width: 2720, height: 1000 } });
        await page.setContent(`<style>body{margin:0;padding:40px;background:#8b8b8b;font:600 26px system-ui,sans-serif;color:#111}h1{font-size:44px;margin:0 0 24px}.g{display:grid;grid-template-columns:repeat(4,640px);gap:24px;justify-items:center;align-items:start}img{display:block;border-radius:10px}.w390{width:390px}.w1440{width:640px}</style><h1>${label}</h1><div class="g">${cols.map((c) => `<div>${c[2]}</div>`).join('')}${['chat', 'settings', 'approval'].map((s) => row(1440, s)).join('')}${['chat', 'settings', 'approval'].map((s) => row(390, s)).join('')}</div>`);
        await page.screenshot({ path: file(`SHEET-${preset}`), fullPage: true });
        await page.close();
      }
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-theme-rich: all checks passed');
  process.exit(failed ? 1 : 0);
})();
