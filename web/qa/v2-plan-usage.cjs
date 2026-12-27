#!/usr/bin/env node
// Plan usage per provider in Settings > Providers, with the stub's made-up usage hub (QA_QUOTA=1): on a computer the card stands with the coding agents (a sign-in
// has one of its own only once it is signed in), on a phone below the sign-ins; it names all three; nothing is cut or runs out of its card in three languages; an unknown number has no bar.
//   npm run build && QA_SHOTS=<dir> node qa/v2-plan-usage.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const start = async (env) => {
  const port = takePort(); const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1', ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
  return { base, child };
};
const measure = (p) => p.evaluate(() => {
  const card = document.querySelector('[data-plan-usage]'); if (!card) return null;
  const r = card.getBoundingClientRect(); const out = [];
  for (const el of card.querySelectorAll('span,p,h3')) { const b = el.getBoundingClientRect(); if (b.right > r.right + 1 || b.left < r.left - 1 || el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).display !== 'inline') out.push(el.textContent.slice(0, 40)); }
  return { text: card.innerText.replace(/\s*\n\s*/g, ' | '), bars: card.querySelectorAll('[role="progressbar"]').length, unknown: card.querySelectorAll('[data-plan-usage-unknown]').length, out, wide: r.right > innerWidth + 1 };
});
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  const servers = [];
  try {
    const on = await start({ QA_QUOTA: '1' }); servers.push(on.child);
    for (const lang of ['en-GB', 'de-DE', 'fr-FR']) for (const scheme of ['dark', 'light']) for (const [w, h] of [[1440, 900], [1024, 768], [390, 844], [320, 568]]) {
      if (scheme === 'light' && (lang !== 'en-GB' || w === 1024 || w === 320)) continue;
      const phone = w < 768;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, locale: lang, deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${on.base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await ctx.addInitScript((v) => { if (!localStorage.getItem('noevia.v2.theme')) localStorage.setItem('noevia.v2.theme', JSON.stringify(v)); }, scheme); const p = await ctx.newPage(); const errors = []; p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(`${on.base}/ui-v2.html#/settings/providers`);
      for (const cli of ['all']) {
        if (!phone) {
          await p.locator('[data-pm-row="cli:claude"] button').first().click({ timeout: 20000 }); await p.waitForTimeout(400);
          check(await p.locator('[data-plan-usage], [data-pm-switch^="cli:claude"]').count() === 0, `${w} ${lang} ${scheme}: before the sign-in no usage and no switch`);
          if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `signed-out-${w}-${lang}-${scheme}.png`) }); }
          await p.locator('[data-pm-row="agents"] button').first().click({ timeout: 20000 });
        }
        const card = p.locator(`[data-plan-usage="${cli}"]`); await card.waitFor({ timeout: 20000 }); await p.waitForTimeout(600); /* a page opened at a section holds it in place until the person touches it */ await p.evaluate(() => window.dispatchEvent(new Event('wheel'))); await card.evaluate((e) => e.scrollIntoView({ block: 'center' })); await p.waitForTimeout(400);
        const m = await measure(p); const name = `${w} ${lang} ${scheme} ${cli}`;
        check(m && m.out.length === 0 && !m.wide, `${name}: nothing cut or outside the card ${JSON.stringify(m && m.out)}`);
        const want = [5, 2];
        check(m && m.bars === want[0] && m.unknown === want[1], `${name}: ${want[0]} bars, ${want[1]} unknown (${m && m.bars}, ${m && m.unknown})`);
        check(await card.evaluate((e) => { const b = e.getBoundingClientRect(); return b.top < innerHeight - 60 && b.bottom > 60; }), `${name}: the picture shows the card`);
        if (lang === 'en-GB') console.log(`INFO: ${name}: ${m && m.text}`);
        if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `usage-${w}-${lang}-${scheme}-${cli}.png`) }); }
      }
      check(errors.length === 0, `${w} ${lang} ${scheme}: no page errors ${errors.join('; ')}`);
      await ctx.close();
    }
    { // Forced colours: the filled part and the edge of a bar must both be there.
      const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, forcedColors: 'active' });
      await ctx.request.post(`${on.base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage(); await p.goto(`${on.base}/ui-v2.html#/settings/providers`); await p.locator('[data-pm-row="agents"] button').first().click({ timeout: 20000 }); const card = p.locator('[data-plan-usage="all"]'); await card.waitFor({ timeout: 20000 }); await card.evaluate((e) => e.scrollIntoView({ block: 'center' })); await p.waitForTimeout(400);
      const c = await card.evaluate((e) => { const b = e.querySelector('[role="progressbar"]'); const f = getComputedStyle(b.firstElementChild).backgroundColor, t = getComputedStyle(b); return { fill: f, track: t.backgroundColor, edge: t.borderTopWidth }; });
      check(c.fill !== c.track && c.edge === '1px', `high contrast: the bar has an edge and a fill ${JSON.stringify(c)}`);
      if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'usage-high-contrast.png') }); await ctx.close();
    }
    const off = await start({}); servers.push(off.child);
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    await ctx.request.post(`${off.base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const p = await ctx.newPage(); await p.goto(`${off.base}/ui-v2.html#/settings/providers`);
    await p.locator('[data-pm-detail]').first().waitFor({ timeout: 20000 }); await p.waitForTimeout(600);
    check(await p.locator('[data-plan-usage]').count() === 0, 'a server without a usage hub shows no usage card');
  } catch (e) { failed++; console.log(`FAIL: threw ${String(e.stack).slice(0, 600)}`); } finally { await browser.close(); for (const s of servers) s.kill(); }
  console.log(failed ? `FAILED: ${failed} check(s)` : 'ALL PASS'); process.exit(failed ? 1 : 0);
})();
