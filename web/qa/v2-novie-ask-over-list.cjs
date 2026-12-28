#!/usr/bin/env node
'use strict';
// Novie asks for permission while one of their lists is open. On a phone the list lies over the whole page, and her question waits five minutes at most: he must see it, reach it and
// answer it there, by the same place as the card of a new device. A real browser and the made-up door only. 320 and sideways in German, 393 in the light, 1280 beside the list.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-ask-over-list'));
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let passed = 0, failed = 0;
const check = (ok, label, detail = '') => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${label}${detail ? `: ${detail}` : ''}`); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUp(base) {
  for (let i = 0; i < 120; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch { /* not yet */ } await wait(100); }
  throw new Error('stub server did not start');
}
const DE = { locale: 'de-DE', phone: true };
const SIZES = { '320-de': { w: 320, h: 568, ...DE }, '393-light': { w: 393, h: 852, locale: 'en-GB', phone: true, light: true }, 'sideways-de': { w: 568, h: 320, ...DE }, 1280: { w: 1280, h: 800, locale: 'en-GB' } };

/** A phone's keyboard, as an iPhone has it: it only takes room from what he sees. 0: gone. */
const openKeyboard = (page, left) => page.evaluate((px) => {
  Object.defineProperty(window.visualViewport, 'height', { configurable: true, get: () => px || window.innerHeight });
  window.visualViewport.dispatchEvent(new Event('resize'));
}, left);
/** Whether he sees this button whole and a press on it lands there. */
const inReach = (page, what) => page.evaluate((sel) => {
  const all = [...document.querySelectorAll(sel)].filter((b) => b.getClientRects().length), b = all[0];
  if (all.length !== 1) return `there ${all.length} times`;
  const r = b.getBoundingClientRect(), low = window.visualViewport.offsetTop + window.visualViewport.height, y = (r.top + r.bottom) / 2;
  if (r.top < 0 || r.bottom > low + 0.5) return `at ${Math.round(r.top)} to ${Math.round(r.bottom)} of ${Math.round(low)}`;
  const hit = [r.left + r.height / 2, (r.left + r.right) / 2, r.right - r.height / 2].map((x) => document.elementFromPoint(x, y));
  return hit.every((h) => b.contains(h)) ? '' : `under ${hit.find((h) => !b.contains(h))?.className || 'something'}`;
}, what);

async function one(browser, name, how, run) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  const door = async (set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(set ? { set } : {}) })).json();
  let ctx, page;
  const shot = async (n) => { fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}-${n}.png`) }); };
  try {
    await waitUp(base);
    ctx = await browser.newContext({ viewport: { width: how.w, height: how.h }, isMobile: !!how.phone, hasTouch: !!how.phone, colorScheme: how.light ? 'light' : 'dark', locale: how.locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
    if (!(await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } })).ok()) throw new Error('login failed');
    await ctx.request.put(`${base}/api/account/preferences`, { data: { locale: how.locale } });
    await ctx.addInitScript((l) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); } catch { /* no storage */ } }, how.light);
    page = await ctx.newPage(); const errors = []; page.on('pageerror', (e) => errors.push(e.message));
    const cdp = await ctx.newCDPSession(page), { key } = await door();
    await cdp.send('WebAuthn.enable');
    const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
    await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
    await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 });
    if (await page.locator('[data-novie-unlock]').count()) await page.locator('[data-novie-unlock]').click({ timeout: 3000 }).catch(() => {});
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 10000 });
    const say = async (words) => { await page.locator('[data-novie-box]').fill(words); await page.locator('[data-novie-send]').click(); };
    await say('#list Garden shed');
    await page.locator('[data-novie-thing-card]').first().waitFor({ timeout: 15000 }); await page.locator('[data-novie-stop]').waitFor({ state: 'detached', timeout: 15000 });
    /** She is at some steps; he opens the list meanwhile, and then she asks. */
    const asks = async (word) => { await say(`#steps ${word}`); await page.locator('[data-novie-thing-card]').first().click(); await page.locator('[data-novie-thing-pane]').waitFor({ timeout: 8000 }); };
    const asked = async () => { await page.locator('[data-novie-ask]').first().waitFor({ state: 'attached', timeout: 15000 }); await page.waitForTimeout(700); };
    await run({ page, door, asks, asked, shot, cdp });
    const side = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth); check(side <= 0, `${name}: nothing sideways`, String(side));
    check(!errors.length, `${name}: no page error`, errors.join(' | '));
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); if (page) await shot('broken').catch(() => {}); } finally { await ctx?.close().catch(() => {}); child.kill(); }
}
const ALLOW = '[data-novie-allow]', DENY = '[data-novie-deny]';

const CASES = [];
for (const [name, how] of Object.entries(SIZES)) {
  CASES.push((b) => one(b, `${name}-allow`, how, async ({ page, asks, asked, shot }) => {
    await asks('#command'); await page.locator('[data-novie-thing-add]').first().fill('Half a thought');
    await asked(); await shot('asks');
    const no = await inReach(page, DENY); check(!no, `${name}: her question is before him, and "Deny" one press away`, no);
    const yes = await inReach(page, ALLOW); check(!yes, `${name}: "Allow once" is in reach too`, yes);
    await page.locator(ALLOW).click({ timeout: 4000 }); await page.waitForFunction(() => !document.querySelector('[data-novie-ask]'), null, { timeout: 8000 });
    check(await page.locator('[data-novie-thing-pane]').isVisible() && await page.locator('[data-novie-thing-add]').first().inputValue() === 'Half a thought', `${name}: answered, and the list is as he left it`);
    await shot('answered');
  }));
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => c(browser))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
