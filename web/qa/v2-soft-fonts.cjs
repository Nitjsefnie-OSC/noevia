#!/usr/bin/env node
// Playwright check + pictures of the font sets (Soft, Onest, SUSE, Classic) and the friendlier words: hello, a waiting turn, a stopped and a broken-off answer.
// 390 and 1440, true black and light. Also: which font files each set asks for, and that nothing moves when they arrive late. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-soft-fonts.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31901);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const file = (name) => path.join(SHOTS, `${name}.png`);
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: file(name) }); };
const WANT = { soft: ['kodchasan', 'onest'], onest: ['onest'], suse: ['suse'], classic: ['inter'] };
const TALK = (end) => [
  { role: 'user', content: 'Is there life on a balcony with no sun?' },
  { role: 'assistant', content: 'Plenty. Ferns love it, ivy doesn\'t mind, and **mint** will try to take over the place.\n\n```js\nconst [dark, set] = useTheme();\nreturn dark ? 0 : 100;\n```\n\nStart with two ferns in the corner by the wall, and water when the top feels dry.', ...end },
];
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[390, 844, true], [1440, 900, false]]) for (const mode of ['dark', 'light']) for (const font of Object.keys(WANT)) {
      const at = `${font}-${w}-${mode}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: mode, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      const asked = new Set(); p.on('request', (r) => { const m = /v2-assets\/([a-z]+)[a-z0-9-]*-(?:latin|wght)[^/]*\.woff2/.exec(r.url()); if (m) asked.add(m[1]); });
      await p.addInitScript(([m, a]) => { localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); }, [mode, font === 'soft' ? {} : { font }]);
      await p.clock.setFixedTime(new Date('2026-12-24T09:41:00'));
      let end = {};
      await p.route(/\/api\/chats\/qa-c1\/history/, (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history: TALK(end), revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));
      await p.goto(`${BASE}/ui-v2.html#/chat`);
      await p.locator('.greet h1').waitFor({ timeout: 15000 }); await p.evaluate(() => document.fonts.ready); await p.waitForTimeout(500);
      const first = [...asked].filter((f) => f !== 'source').sort();
      check(JSON.stringify(first) === JSON.stringify(WANT[font]), `${at}: only its own files are fetched (${[...asked].join(', ')})`);
      check(/^Hey /.test(await p.locator('.greet h1').innerText()) && (await p.locator('[data-greet-more]').innerText()) === 'Good to have you back.', `${at}: hello`);
      const m = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - document.documentElement.clientWidth, h1: getComputedStyle(document.querySelector('.greet h1')).fontFamily.split(',')[0].replace(/"/g, ''), body: getComputedStyle(document.body).fontFamily.split(',')[0].replace(/"/g, '') }));
      check(m.side <= 0, `${at}: nothing sideways (${m.h1} / ${m.body})`);
      await shot(p, `hello-${at}`);
      for (const [name, e, words] of [['chat', {}, null], ['stopped', { stopped: true }, 'Stopped. This much stays here.'], ['broken', { interrupted: true }, 'That answer broke off halfway. Your message and this half are safe.']]) {
        end = e; await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.reload();
        await p.getByText('Start with two ferns').waitFor({ timeout: 15000 }); await p.waitForTimeout(400);
        if (words) check((await p.locator('[data-role="assistant"]').last().innerText()).replace(/\s+/g, ' ').includes(words), `${at}: ${name}`);
        await shot(p, `${name}-${at}`);
      }
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
      const set = p.getByRole('radiogroup', { name: 'Font', exact: true }); await set.waitFor({ timeout: 15000 }); await set.evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(350);
      check((await set.getByRole('radio').evaluateAll((b) => Math.min(...b.map((x) => x.getBoundingClientRect().height)))) >= (phone ? 44 : 28), `${at}: big enough to tap`);
      await shot(p, `settings-${at}`);
      if (phone && mode === 'dark' && font === 'soft') {
        await p.goto(`${BASE}/ui-v2.html#/diary`); await p.waitForTimeout(1200); await shot(p, 'diary-soft-390-dark');
        await p.evaluate(async () => { for (const f of ['Onest', 'SUSE', 'Kodchasan', 'Inter Variable']) await document.fonts.load(`600 16px "${f}"`); await document.fonts.load('400 16px SUSE'); });
        const freq = { e: 10.2, t: 7.5, a: 6.5, o: 6.2, i: 5.7, n: 5.7, s: 5.3, h: 5, r: 4.9, d: 3.5, l: 3.3, u: 2.3, c: 2.2, m: 2, f: 2, w: 1.7, y: 1.6, p: 1.5, v: 0.8, b: 1.3, g: 1.6, k: 0.6, j: 0.1, q: 0.1, x: 0.1, z: 0.1, ' ': 18 };
        const wide = await p.evaluate((q) => { const c = document.createElement('canvas').getContext('2d'); const avg = (font) => { c.font = font; let s = 0; let n = 0; for (const [ch, k] of Object.entries(q)) { s += c.measureText(ch).width * k; n += k; } return s / n / 100; }; return { onest: avg('400 100px Onest'), suse: avg('400 100px SUSE'), kodchasan: avg('600 100px Kodchasan') }; }, freq);
        console.log(`WIDTHS ${JSON.stringify(wide)}`);
      }
      await ctx.close();
    }
    // Late files: the stand-in keeps the lines where they are.
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'dark' });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage(); let let_go; const gate = new Promise((r) => { let_go = r; });
      await p.route(/\.woff2/, async (route) => { await gate; await route.continue(); });
      await p.route(/\/api\/chats\/qa-c1\/history/, (route) => route.fulfill({ json: { history: TALK({}), revision: 'qa-r1' } }));
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`, { waitUntil: 'commit' }); await p.getByText('Start with two ferns').waitFor({ timeout: 15000 });
      const read = () => p.evaluate(() => ({ stand: document.fonts.size && [...document.fonts].filter((f) => /Stand-in/.test(f.family) && f.status === 'loaded').length, bottom: Math.round(document.querySelector('[data-role="assistant"] .markdown-preview').getBoundingClientRect().height) }));
      const a = await read(); let_go(); await p.evaluate(() => document.fonts.ready); await p.waitForTimeout(500); const b = await read();
      console.log(`LATE before ${JSON.stringify(a)} after ${JSON.stringify(b)}`);
      check(a.stand === 0 || Math.abs(a.bottom - b.bottom) <= 28, `late files move the answer by ${Math.abs(a.bottom - b.bottom)}px${a.stand === 0 ? ' (this machine has none of the stand-in fonts)' : ''}`);
      await ctx.close();
    }
    if (SHOTS) {
      const img = (n) => `<img src="data:image/png;base64,${fs.readFileSync(file(n)).toString('base64')}">`;
      const page = await browser.newPage({ viewport: { width: 4 * 406 + 16, height: 800 }, deviceScaleFactor: 2 });
      await page.setContent(`<style>body{margin:0;padding:16px;background:#777;display:grid;grid-template-columns:repeat(4,390px);gap:16px;font:600 22px sans-serif}img{width:390px;border-radius:14px;display:block}</style>${['Soft', 'Onest', 'SUSE', 'Classic'].map((x) => `<div>${x}</div>`).join('')}${['hello', 'chat', 'broken'].map((s) => Object.keys(WANT).map((f) => img(`${s}-${f}-390-dark`)).join('')).join('')}${Object.keys(WANT).map((f) => img(`chat-${f}-390-light`)).join('')}`);
      await page.screenshot({ path: file('SHEET-fonts'), fullPage: true }); await page.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-soft-fonts: all checks passed');
  process.exit(failed ? 1 : 0);
})();
