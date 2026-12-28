#!/usr/bin/env node
'use strict';
// Her pictures on Novie's page in a real browser, with the made-up door only (never her real chat, home or door): she draws a lemon.
// Phone 320 (German) and 393, computer 1280, black and light: it is really drawn, opens large, can be saved, nine at once fit, a missing one is told, and nothing of it is asked for elsewhere.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-pictures'));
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

async function doorApi(base, set) {
  const res = await fetch(`${base}/api/qa-novie-tab`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(set ? { set } : {}),
  });
  return res.json();
}

async function addPasskey(ctx, page, base) {
  const { key } = await doorApi(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true },
  });
  await cdp.send('WebAuthn.addCredential', {
    authenticatorId,
    credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 },
  });
}

async function setLanguage(ctx, base, locale) {
  await ctx.request.put(`${base}/api/account/preferences`, { data: { locale } }).catch(() => {});
}

const CASES = [{ name: '320-de-black', w: 320, h: 640, locale: 'de-DE', phone: true }, { name: '393-black', w: 393, h: 852, locale: 'en-GB', phone: true }, { name: '393-light', w: 393, h: 852, locale: 'en-GB', phone: true, light: true }, { name: '1280-black', w: 1280, h: 800, locale: 'en-GB' }, { name: '1280-light', w: 1280, h: 800, locale: 'en-GB', light: true }];

async function one(browser, { name, w, h, locale, phone = false, light = false }) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  try {
    await waitUp(base);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2, acceptDownloads: true });
    const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (!login.ok()) throw new Error(`login failed: ${login.status()}`);
    await setLanguage(ctx, base, locale);
    const page = await ctx.newPage(), elsewhere = [], errors = [];
    page.on('request', (r) => { if (!r.url().startsWith(base) && !/^(data|blob):/.test(r.url())) elsewhere.push(r.url()); });
    page.on('pageerror', (e) => errors.push(e.message));
    await ctx.addInitScript((l) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); if (!l) localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* no storage */ } }, light);
    await addPasskey(ctx, page, base);
    await page.goto(`${base}/#/agents`);
    // It may open by itself; where the browser wants a press first, the button is there.
    await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 });
    if (await page.locator('[data-novie-tab="open"]').count() === 0) await page.locator('[data-novie-unlock]').click().catch(() => {});
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 15000 });
    const say = async (words) => { await page.locator('[data-novie-tab] textarea').fill(words); await page.keyboard.press(phone ? 'Control+Enter' : 'Enter'); if (await page.locator('[data-novie-tab] textarea').inputValue()) await page.locator('[data-novie-tab] [data-control=send], [data-novie-tab] button[type=submit]').first().click(); };
    const drawn = (n) => page.waitForFunction((k) => { const i = [...document.querySelectorAll('[data-novie-picture] img')]; for (const x of i) x.loading = 'eager'; return i.length === k && i.every((x) => x.naturalWidth === 48); }, n, { timeout: 20000 }).then(() => true, () => false);
    const fits = async (what) => { const over = await page.evaluate(() => Math.max(document.documentElement.scrollWidth - innerWidth, ...[...document.querySelectorAll('[data-novie-pictures]')].map((e) => Math.round(e.getBoundingClientRect().right - innerWidth)))); check(over <= 0, `${name}: ${what}: nothing sideways`, String(over)); };
    const shot = async (n) => { fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}-${n}.png`) }); };
    await say('#draw me a lemon'); check(await drawn(1), `${name}: her picture is really drawn`); await fits('one'); await shot('1-talk');
    const small = await page.locator('button[data-novie-picture]').first().boundingBox(); check(small.width >= 44 && small.height >= 44, `${name}: big enough for a finger`, `${Math.round(small.width)} x ${Math.round(small.height)}`);
    await page.locator('button[data-novie-picture]').first().click(); const large = page.locator('[data-novie-large]'); await large.waitFor({ timeout: 5000 }); await page.waitForTimeout(400);
    const box = await large.locator('img').boundingBox(), all = await large.boundingBox(); check(box.width > small.width * 1.5 && all.x >= 0 && all.x + all.width <= w + 1 && all.y >= 0 && all.y + all.height <= h + 1, `${name}: large, and all of it in view`, `${Math.round(box.width)} x ${Math.round(box.height)}`); await shot('2-large');
    const [file] = await Promise.all([page.waitForEvent('download', { timeout: 8000 }), large.locator('a[download]').click()]); const bytes = fs.readFileSync(await file.path());
    check(/^novie-\d{4}-\d\d-\d\d\.png$/.test(file.suggestedFilename()) && bytes.subarray(1, 4).toString() === 'PNG', `${name}: saved as a picture`, file.suggestedFilename());
    await page.keyboard.press('Escape'); await large.waitFor({ state: 'detached', timeout: 5000 }); check(await page.waitForFunction(() => document.activeElement?.hasAttribute('data-novie-picture'), null, { timeout: 3000 }).then(() => true, () => false), `${name}: closed, and the focus is back on it`);
    await say('#draw #many #missing nine'); check(await drawn(10), `${name}: nine more, all drawn`); await fits('nine'); check(/1 picture can.t be shown|1 Bild lässt sich hier nicht zeigen/.test(await page.locator('[data-novie-tab]').innerText()), `${name}: the missing one is told`); await shot('3-nine');
    await page.reload(); await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 }); check(await drawn(10), `${name}: after a reload they are all there`);
    await doorApi(base, { forgetPictures: true }); await page.reload(); await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 });
    await page.evaluate(() => { for (const x of document.querySelectorAll('[data-novie-picture] img')) x.loading = 'eager'; }); check(await page.locator('[data-novie-picture=gone]').first().waitFor({ timeout: 15000 }).then(() => true, () => false), `${name}: what can't be fetched any more is said`); await fits('gone'); await shot('4-gone');
    check(elsewhere.length === 0, `${name}: nothing is asked for elsewhere`, elsewhere.join(' ')); check(errors.length === 0, `${name}: no page error`, errors.join(' | '));
    await ctx.close();
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { child.kill(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => one(browser, c))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
