#!/usr/bin/env node
// Playwright check + pictures of the small light (at Send, or at the shield while an approval waits) and of fresh ink (the newest words of a reply cool to
// the text colour), on the four themes that have a light. 390 and 1440, true black and light. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-soft-light.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31899);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const file = (name) => path.join(SHOTS, `${name}.png`);
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: file(name) }); };
const TALK = [
  { role: 'user', content: 'Is there life on a balcony with no sun?' },
  { role: 'assistant', content: 'Plenty. Ferns love it, ivy doesn\'t mind, and mint will try to take over the place.\n\nStart with two ferns in the corner by the wall. Give them a pot that is wider than deep, and water when the top feels dry.' },
];
const PENDING = [{ id: 'qa-ap-1', kind: 'write', card: { id: 'qa-ap-1', name: 'write_file', targetKind: 'drive', target: 'Home/balcony.md', args: JSON.stringify({ path: 'Home/balcony.md', content: '# Balcony\n\nTwo ferns, one ivy.' }) } }];

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_LONG_REPLY: Array(6).fill('Plenty. Ferns love it, ivy doesn\'t mind, and mint will try to take over the place. Start with two ferns in the corner by the wall, in a pot that is wider than deep.').join(' ') }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[390, 844, true], [1440, 900, false]]) for (const mode of ['dark', 'light']) {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: mode, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      for (const preset of ['burgundy', 'cobalt', 'pine', 'terracotta', 'slate']) {
        const at = `${preset}-${w}-${mode}`;
        const p = await ctx.newPage();
        p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
        await p.addInitScript(([m, a]) => { localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); }, [mode, { preset }]);
        let pending = [];
        await p.route(/\/api\/tool-approvals(\?|\/|$)/, (route) => route.fulfill({ json: { pending } }));
        for (const [id, history] of [['qa-c1', TALK], ['qa-c2', [{ role: 'user', content: 'Keep that in a note, please.' }]]]) await p.route(new RegExp(`/api/chats/${id}/history`), (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history, revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));
        const light = (sel) => p.evaluate((q) => { const el = document.querySelector(q); const v = el ? getComputedStyle(el).backgroundImage : 'none'; return /radial-gradient/.test(v) && !/^radial-gradient\([^,]*, (rgba\(0, 0, 0, 0\)|transparent|oklab\(0 0 0 \/ 0\)|color\(srgb 0 0 0 \/ 0\))/.test(v); }, sel);

        await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`);
        await p.getByText('Start with two ferns').waitFor({ timeout: 15000 });
        await p.locator('.composer textarea').fill(''); // the draft of the theme before
        await p.waitForTimeout(100);
        check(!(await light('.composer')), `${at}: dark while there is nothing to send`);
        await p.locator('.composer textarea').fill('And in winter?');
        await p.waitForTimeout(350);
        check((await light('.composer')) === (preset !== 'slate'), `${at}: ${preset === 'slate' ? 'a theme without a light stays without' : 'a light at Send for your words'}`);
        await shot(p, `send-${at}`);

        pending = PENDING;
        await p.goto(`${BASE}/ui-v2.html#/chat/qa-c2`);
        await p.locator('[data-approval="open"]').first().waitFor({ state: 'visible', timeout: 15000 });
        await p.locator('.composer textarea').fill('And in winter?').catch(() => undefined);
        await p.waitForTimeout(350);
        check(await light('.nv-approval'), `${at}: an amber light at the shield`);
        check(!(await light('.composer')), `${at}: and none at Send meanwhile`);
        await shot(p, `approval-${at}`);
        pending = [];

        if (preset === 'burgundy' || (preset === 'cobalt' && phone)) {
          for (const calm of [false, true]) {
            await p.emulateMedia({ reducedMotion: calm ? 'reduce' : 'no-preference' });
            await p.goto(`${BASE}/ui-v2.html#/chat`); await p.reload();
            const box = p.locator('.composer textarea').first();
            await box.waitFor({ timeout: 15000 });
            await box.fill('longreply please');
            await p.evaluate(() => { window.qaInk = 0; const t = setInterval(() => { window.qaInk = Math.max(window.qaInk, [...(CSS.highlights?.keys() ?? [])].filter((k) => k.startsWith('nv-ink')).length); }, 15); window.qaStop = () => clearInterval(t); });
            await box.press(phone ? 'Control+Enter' : 'Enter');
            if (!(await p.locator('[data-role="assistant"]').count())) await p.locator('.composer [data-control="send"]').click({ timeout: 2000 }).catch(() => undefined);
            await p.locator('.nv-streaming-prose').first().waitFor({ timeout: 15000 });
            await p.waitForTimeout(2600);
            const ink = await p.evaluate(() => window.qaInk);
            check(calm ? ink === 0 : ink > 0, `${at}: ${calm ? 'no ink with less motion' : `the newest words are lit (${ink} tones at once)`}`);
            if (!calm) {
              await p.evaluate(() => { for (const el of document.querySelectorAll('.msg-u, .top .title')) { const w = document.createTreeWalker(el, 4); for (let n = w.nextNode(); n; n = w.nextNode()) if (/longreply/.test(n.data)) n.data = 'Is there life on a balcony?'; } });
              await shot(p, `ink-${at}`);
              check((await p.locator('.nv-streaming-prose span[class*="ink"], .nv-streaming-prose mark').count()) === 0, `${at}: the text itself is plain`);
              await p.locator('.composer .send.stop').click();
              await p.waitForTimeout(1100);
              const cdp = await ctx.newCDPSession(p); await cdp.send('Performance.enable');
              const metric = async () => Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((x) => [x.name, x.value]));
              const a = await metric(); await p.waitForTimeout(1000); const b = await metric();
              check((await p.evaluate(() => [...CSS.highlights.keys()].filter((k) => k.startsWith('nv-ink')).length)) === 0, `${at}: cooled, nothing lit is left`);
              check(b.LayoutCount - a.LayoutCount <= 2, `${at}: and the page rests (${b.LayoutCount - a.LayoutCount} layouts in a second)`);
            }
            await p.evaluate(() => window.qaStop());
          }
        }
        await p.close();
      }
      await ctx.close();
    }
    if (SHOTS) {
      const img = (n) => `<img src="data:image/png;base64,${fs.readFileSync(file(n)).toString('base64')}">`;
      const sheet = async (name, cols, rows, width) => {
        const page = await browser.newPage({ viewport: { width: cols * (width + 16) + 16, height: 800 }, deviceScaleFactor: 2 });
        await page.setContent(`<style>body{margin:0;padding:16px;background:#777;display:grid;grid-template-columns:repeat(${cols},${width}px);gap:16px}img{width:${width}px;border-radius:14px;display:block}</style>${rows.map(img).join('')}`);
        await page.screenshot({ path: file(name), fullPage: true }); await page.close();
      };
      await sheet('SHEET-burgundy', 3, ['dark', 'light'].flatMap((m) => ['send', 'ink', 'approval'].map((s) => `${s}-burgundy-390-${m}`)), 390);
      await sheet('SHEET-themes', 4, ['dark', 'light'].flatMap((m) => ['burgundy', 'cobalt', 'pine', 'terracotta'].map((t) => `send-${t}-390-${m}`)), 390);
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-soft-light: all checks passed');
  process.exit(failed ? 1 : 0);
})();
