#!/usr/bin/env node
'use strict';
// Browser QA for "Away until about {time}" on Novie's page using the made-up door only (never her real chat/home/door).
// Checks 320 px German (dark), 393 px (dark & light), and 1280 px (dark & light), plus another-day wakes and return to awake.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-away'));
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

async function runCase({ browser, base, name, width, height, locale, colorScheme, isMobile, wakesOffsetMs, checkOtherDay = false, checkReturn = false, shotFile }) {
  const ctx = await browser.newContext({
    viewport: { width, height },
    isMobile,
    hasTouch: isMobile,
    colorScheme,
    locale,
    reducedMotion: 'reduce',
  });
  try {
    const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (!login.ok()) throw new Error(`login failed: ${login.status()}`);
    await setLanguage(ctx, base, locale);
    const page = await ctx.newPage();
    await ctx.addInitScript((s) => {
      Document.prototype.hasFocus = () => false;
      try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch {}
    }, colorScheme);
    await addPasskey(ctx, page, base);

    const state = { novie: 'away', wakes: new Date(Date.now() + wakesOffsetMs).toISOString() };
    await page.route('**/api/novie-tab/status', async (route) => {
      const res = await route.fetch();
      const body = await res.json().catch(() => null);
      if (body && body.unlocked) {
        body.novie = state.novie;
        body.wakes = state.wakes;
      }
      await route.fulfill({ response: res, json: body });
    });

    await page.goto(`${base}/#/agents`);
    const unlock = page.locator('[data-novie-unlock]');
    await unlock.waitFor({ state: 'visible', timeout: 15000 });
    await unlock.click();
    await page.locator('[data-novie-tab="open"]').waitFor({ state: 'visible', timeout: 15000 });
    await page.locator('[data-novie-away]').waitFor({ state: 'visible', timeout: 10000 });

    // Force locale via preferences UI/API check or verify expected text
    const bar = await page.locator('.nt-bar small').innerText();
    const note = await page.locator('[data-novie-away]').innerText();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
    const barFit = await page.locator('.nt-bar small').evaluate((e) => e.scrollWidth <= e.clientWidth + 2);
    const statusCount = await page.locator('[role="status"]').evaluateAll((els, rx) => els.filter((el) => new RegExp(rx).test(el.textContent || '')).length, locale.startsWith('de') ? 'Abwesend bis etwa' : 'Away until about');
    check(statusCount === 1, `${name}: single sr-only status announcement`, `count=${statusCount}`);
    check(!overflow, `${name}: no horizontal overflow`, `overflow=${overflow}`);
    check(!bar.includes('\u2014') && !note.includes('\u2014'), `${name}: no em dash`);
    if (locale.startsWith('de')) {
      check(bar.includes('Abwesend bis etwa') && note.includes('Novie probiert gerade etwas aus'), `${name}: German wording`, JSON.stringify(bar));
    } else {
      check(bar.includes('Away until about') && note.includes('What you write is kept, and she answers when she’s back.'), `${name}: English wording`, JSON.stringify(bar));
    }
    check(barFit || width >= 393, `${name}: header bar fits`, `barFit=${barFit}, bar=${JSON.stringify(bar)}`);
    if (checkOtherDay) {
      const dayNum = String(new Date(state.wakes).getDate());
      check(bar.includes(dayNum) && note.includes(dayNum), `${name}: another day shown`, JSON.stringify(bar));
    }
    if (shotFile) {
      fs.mkdirSync(OUT, { recursive: true });
      await page.screenshot({ path: path.join(OUT, shotFile) });
    }
    if (checkReturn) {
      state.novie = 'awake';
      state.wakes = null;
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      await page.reload({ waitUntil: 'domcontentloaded' });
      await page.locator('[data-novie-tab="open"]').waitFor({ state: 'visible', timeout: 15000 });
      const awayGone = (await page.locator('[data-novie-away]').count()) === 0;
      const barBack = await page.locator('.nt-bar small').innerText();
      check(awayGone && !barBack.includes('Away until about'), `${name}: away line clears when back`, JSON.stringify(barBack));
    }
  } finally {
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}`);
    process.exit(1);
  }
  const port = takePort();
  const base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' },
    stdio: 'ignore',
  });
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    await waitUp(base);
    await runCase({ browser, base, name: 'phone320-de-dark', width: 320, height: 568, locale: 'de-DE', colorScheme: 'dark', isMobile: true, wakesOffsetMs: 90 * 60_000, shotFile: 'away-320-de-dark.png' });
    // Near midnight the time falls on tomorrow; two days away it is a day. Both have to fit the narrowest phone in German, whenever this runs.
    await runCase({ browser, base, name: 'phone320-de-tomorrow', width: 320, height: 568, locale: 'de-DE', colorScheme: 'dark', isMobile: true, wakesOffsetMs: 11 * 3600_000 });
    await runCase({ browser, base, name: 'phone320-de-days', width: 320, height: 568, locale: 'de-DE', colorScheme: 'dark', isMobile: true, wakesOffsetMs: 2 * 86_400_000, checkOtherDay: true, shotFile: 'away-320-de-days.png' });
    await runCase({ browser, base, name: 'phone393-en-dark', width: 393, height: 852, locale: 'en-GB', colorScheme: 'dark', isMobile: true, wakesOffsetMs: 90 * 60_000, shotFile: 'away-393-dark.png', checkReturn: true });
    await runCase({ browser, base, name: 'phone393-en-light', width: 393, height: 852, locale: 'en-GB', colorScheme: 'light', isMobile: true, wakesOffsetMs: 2 * 86_400_000, checkOtherDay: true, shotFile: 'away-393-light-other-day.png' });
    await runCase({ browser, base, name: 'desktop1280-en-dark', width: 1280, height: 800, locale: 'en-GB', colorScheme: 'dark', isMobile: false, wakesOffsetMs: 90 * 60_000, shotFile: 'away-1280-dark.png' });
    await runCase({ browser, base, name: 'desktop1280-en-light', width: 1280, height: 800, locale: 'en-GB', colorScheme: 'light', isMobile: false, wakesOffsetMs: 90 * 60_000, shotFile: 'away-1280-light.png' });
  } finally {
    await browser.close().catch(() => {});
    child.kill();
  }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
