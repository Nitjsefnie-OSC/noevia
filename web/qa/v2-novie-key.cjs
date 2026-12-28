#!/usr/bin/env node
'use strict';
// Novie's tab on a device that doesn't have her passkey, in a real browser with the made-up door only: why it stays locked, and the way over the phone.
// Phone 320 (German) and 393, computer 1280; the browser's own answer is played, because no test machine has a phone beside it.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-key'));
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let passed = 0;
let failed = 0;
const check = (ok, label, detail = '') => {
  if (ok) { passed += 1; console.log(`PASS ${label}${detail ? `: ${detail}` : ''}`); }
  else { failed += 1; console.log(`FAIL ${label}${detail ? `: ${detail}` : ''}`); }
};

const wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUp(base) {
  for (let i = 0; i < 120; i += 1) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch {}
    await wait(100);
  }
  throw new Error('stub server did not start');
}

async function setLanguage(ctx, base, locale) {
  await ctx.request.put(`${base}/api/account/preferences`, { data: { locale } }).catch(() => {});
}

const CASES = [{ name: '320-de', w: 320, h: 568, locale: 'de-DE', phone: true }, { name: '393', w: 393, h: 852, locale: 'en-GB', phone: true, light: true }, { name: '1280', w: 1280, h: 800, locale: 'en-GB' }, { name: '1280-none', w: 1280, h: 800, locale: 'en-GB', none: true }];

async function one(browser, { name, w, h, locale, phone = false, light = false, none = false }) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  try {
    await waitUp(base);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
    if (!(await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } })).ok()) throw new Error('login failed');
    await setLanguage(ctx, base, locale);
    await ctx.addInitScript(([l, no]) => {
      try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); } catch { /* no storage */ }
      window.__asked = [];
      if (no) { delete window.PublicKeyCredential; return; }
      window.PublicKeyCredential.getClientCapabilities = async () => ({ hybridTransport: true }); // a test machine has no radio for a phone, and says so
      navigator.credentials.get = async (o) => { window.__asked.push({ hints: o.publicKey.hints ?? null, keys: o.publicKey.allowCredentials.length, verify: o.publicKey.userVerification }); throw new DOMException('no', 'NotAllowedError'); };
    }, [light, none]);
    const page = await ctx.newPage(), errors = []; page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${base}/#/agents`); const button = page.locator('[data-novie-unlock]'); await button.waitFor({ timeout: 15000 }); await page.waitForTimeout(300);
    await button.click(); const why = page.locator('[data-novie-key]'); await why.waitFor({ timeout: 8000 });
    const words = await why.innerText(), wanted = none ? /don.t work in this browser or app/ : locale === 'de-DE' ? /nur mit dem Passkey, der für sie eingerichtet wurde/ : /only with the passkey that was set up for her/;
    check(wanted.test(words), `${name}: it says why`, words.slice(0, 60)); const over = page.locator('[data-novie-phone]');
    check(await over.count() === (none ? 0 : 1), `${name}: the phone is offered only where it can work`);
    if (!none) { const n = await page.evaluate(() => window.__asked.length); await over.click(); await page.waitForFunction((k) => window.__asked.length > k, n, { timeout: 8000 }); const asked = await page.evaluate(() => window.__asked); check(asked.at(-1).hints?.[0] === 'hybrid' && asked.at(-1).keys === 1 && asked.at(-1).verify === 'required' && asked[n - 1].hints === null, `${name}: the browser is asked for its code, the key and the check stay the same`, JSON.stringify(asked.at(-1))); await why.waitFor({ timeout: 8000 }); const b = await over.boundingBox(); check(!phone || b.height >= 44, `${name}: big enough for a finger`, String(b.height)); }
    const side = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth); check(side <= 0, `${name}: nothing sideways`, String(side));
    await page.locator('[data-novie-key]').scrollIntoViewIfNeeded(); fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}.png`) }); check(errors.length === 0, `${name}: no page error`, errors.join(' | ')); await ctx.close();
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { child.kill(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => one(browser, c))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
