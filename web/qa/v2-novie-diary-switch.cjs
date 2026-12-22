#!/usr/bin/env node
// Playwright check + pictures of Settings > Account > "Novie can use the Diary" (contract: /api/diary/hermes-bridge/novie-switch), with the
// endpoint answered here (synthetic data). 1280x800 and 390x844 touch, dark and light: off, the question, waiting, on, off again; every
// control 44 px on a phone, nothing sideways.   npm run build && QA_SHOTS=<dir> node qa/v2-novie-diary-switch.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31877);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };

async function signIn(p) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 15000 });
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  if (await p.locator('input[autocomplete^="username"]').count()) {
    await p.locator('input[autocomplete^="username"]').fill('qa-v2');
    await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
    await p.locator('button[type=submit]').click();
    await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
    const later = p.getByRole('button', { name: 'Set up later' });
    if (await later.count()) await later.click();
  }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, phone] of [[1280, 800, false], [390, 844, true]]) for (const scheme of ['dark', 'light']) {
      const at = `${w} ${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      const p = await ctx.newPage();
      const st = { available: true, unavailableReason: null, enabled: false, state: 'off', candidateTokens: [{ id: 'a'.repeat(32), label: 'novie' }] };
      let refuse = true; // the first turn-on fails: the row must say so and stay off
      await p.route(/\/api\/diary\/hermes-bridge\/novie-switch(\/|$)/, async (route) => {
        const url = route.request().url();
        if (url.endsWith('/enable') && refuse) { refuse = false; await route.fulfill({ status: 500, contentType: 'application/json', body: '{"error":"unknown"}' }); return; }
        if (url.endsWith('/enable')) { st.enabled = true; st.state = 'waiting_for_mac'; }
        if (url.endsWith('/disable')) { st.enabled = false; st.state = 'off'; st.jobsPaused = false; }
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(st) });
      });
      await p.route('**/api/profile', async (route) => {
        const res = await route.fetch(); const body = await res.json();
        if (body.user) body.user.diaryEnabled = true;
        await route.fulfill({ response: res, json: body });
      });
      await p.goto(`${BASE}/`); await signIn(p);
      await p.evaluate((s) => { document.documentElement.dataset.theme = s; }, scheme);
      await p.goto(`${BASE}/#/settings/account`);
      const row = p.locator('[data-novie-diary]');
      await row.waitFor({ state: 'visible', timeout: 15000 });
      await row.scrollIntoViewIfNeeded();
      const sw = row.getByRole('switch');
      const press = (l) => (phone ? l.tap() : l.click());
      const fits = async (what) => {
        const m = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - document.documentElement.clientWidth, small: [...document.querySelectorAll('[data-novie-diary] button')].map((b) => { const s = b.closest('span') && b.getAttribute('role') === 'switch' ? b.closest('span') : b; return Math.round(s.getBoundingClientRect().height); }).filter((x) => x < 44) }));
        check(m.side <= 0 && (!phone || m.small.length === 0), `${at}: ${what} fits (${JSON.stringify(m)})`);
      };
      check((await sw.getAttribute('aria-checked')) === 'false', `${at}: off at first`); await fits('off'); await shot(p, `off-${w}-${scheme}`);
      await press(sw);
      const ask = p.locator('[data-novie-diary-confirm]'); await ask.waitFor({ state: 'visible' });
      check((await sw.getAttribute('aria-checked')) === 'false', `${at}: still off while it asks`); await ask.scrollIntoViewIfNeeded(); check(/pause if they use outside services, until you turn this off\. Workflows still start, .*\. Backups keep running\./.test(await ask.innerText()), `${at}: says what pauses before it is turned on`); await fits('the question'); await shot(p, `asks-${w}-${scheme}`);
      await press(ask.getByRole('button', { name: 'Turn on' }));
      const alert = row.getByRole('alert'); await alert.waitFor({ timeout: 5000 });
      check((await sw.getAttribute('aria-checked')) === 'false', `${at}: a failed turn-on says so and stays off`); await fits('the failure'); await shot(p, `failed-${w}-${scheme}`);
      await press(ask.getByRole('button', { name: 'Turn on' }));
      await p.locator('[data-novie-diary="waiting_for_mac"]').waitFor({ timeout: 5000 }); await fits('waiting'); await shot(p, `waiting-${w}-${scheme}`);
      st.state = 'on'; st.deviceKeyFingerprint = 'a1b2-c3d4-e5f6-0718'; st.jobsPaused = true;
      await p.locator('[data-novie-diary="on"]').waitFor({ timeout: 13000 });
      check((await row.innerText()).includes('On until you turn it off.'), `${at}: turns to on by itself`); check((await row.innerText()).includes('Code of her computer: a1b2-c3d4-e5f6-0718'), `${at}: shows the code to compare`); await fits('on'); await shot(p, `on-${w}-${scheme}`);
      await press(sw); await p.locator('[data-novie-diary="off"]').waitFor({ timeout: 5000 });
      check((await sw.getAttribute('aria-checked')) === 'false', `${at}: one tap turns it off`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-novie-diary-switch: all checks passed');
  process.exit(failed ? 1 : 0);
})();
