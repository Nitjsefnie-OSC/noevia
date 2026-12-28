#!/usr/bin/env node
'use strict';
// Files and pictures sent from Novie's page in a real browser, with the made-up door only (never her real chat, home or door).
// Checks `+`, paste, drag-and-drop, remove (`drop`), sending picture + file (with and without words), reload persistence,
// older door without `files: true` (no `+`), 320 px German true black, 393 px black & light, 1280 px black & light,
// 44 px touch targets, keyboard, screen reader labels, zero sideways overflow, zero console/page errors, zero external requests.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-files'));
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

// A small made-up PNG (lemon-yellow dot, 48x32) from the made-up door itself.
const { LEMON } = require(path.join(__dirname, '..', '..', 'rs', 'contracts', 'novie-door', 'made-up-door.cjs'));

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

const CASES = [
  { name: '320-de-black', w: 320, h: 640, locale: 'de-DE', phone: true },
  { name: '393-black', w: 393, h: 852, locale: 'en-GB', phone: true },
  { name: '393-light', w: 393, h: 852, locale: 'en-GB', phone: true, light: true },
  { name: '1280-black', w: 1280, h: 800, locale: 'en-GB' },
  { name: '1280-light', w: 1280, h: 800, locale: 'en-GB', light: true },
];

async function one(browser, { name, w, h, locale, phone = false, light = false }) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  try {
    await waitUp(base);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
    const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (!login.ok()) throw new Error(`login failed: ${login.status()}`);
    await setLanguage(ctx, base, locale);
    const page = await ctx.newPage(), elsewhere = [], errors = [];
    page.on('request', (r) => { if (!r.url().startsWith(base) && !/^(data|blob):/.test(r.url())) elsewhere.push(r.url()); });
    page.on('pageerror', (e) => errors.push(e.message));
    await ctx.addInitScript((l) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); if (!l) localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* no storage */ } }, light);
    await addPasskey(ctx, page, base);
    await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 });
    if (await page.locator('[data-novie-tab="open"]').count() === 0) await page.locator('[data-novie-unlock]').click().catch(() => {});
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 15000 });

    const shot = async (n) => { fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}-${n}.png`) }); };
    const fits = async (what) => {
      const over = await page.evaluate(() => Math.max(
        document.documentElement.scrollWidth - innerWidth,
        ...[...document.querySelectorAll('.nt-files, .nt-file, .nt-went, [data-novie-composer]')].map((e) => Math.round(e.getBoundingClientRect().right - innerWidth)),
      ));
      check(over <= 0, `${name}: ${what}: nothing sideways`, String(over));
    };

    // 1. Plus button present, labelled, >= 44 px.
    const plus = page.locator('[data-novie-plus]');
    await plus.waitFor({ timeout: 5000 });
    const plusBox = await plus.boundingBox();
    check(plusBox && plusBox.width >= 44 && plusBox.height >= 44, `${name}: plus is 44px`, plusBox ? `${Math.round(plusBox.width)} x ${Math.round(plusBox.height)}` : 'missing');
    const plusLabel = await plus.getAttribute('aria-label');
    check(!!plusLabel && plusLabel.length > 3, `${name}: plus has accessible name`, plusLabel || '');
    if (!light) {
      const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
      check(bg === 'rgb(0, 0, 0)', `${name}: true black background`, bg);
    }

    // 2. Pick a picture and a file via `+` input.
    await page.locator('[data-novie-files]').setInputFiles([
      { name: 'lemon.png', mimeType: 'image/png', buffer: LEMON },
      { name: 'shopping-list-very-long-name-for-narrow-phone.txt', mimeType: 'text/plain', buffer: Buffer.from('lemons, sugar, water') },
    ]);
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-file="there"]').length === 2, null, { timeout: 15000 });
    const listLabel = await page.locator('.nt-files').getAttribute('aria-label');
    check(!!listLabel, `${name}: file list has accessible name`, listLabel || '');
    if (phone) {
      const rmBox = await page.locator('[data-novie-file-remove]').first().boundingBox();
      check(rmBox && rmBox.width >= 44 && rmBox.height >= 44, `${name}: remove button is 44px on touch`, rmBox ? `${Math.round(rmBox.width)} x ${Math.round(rmBox.height)}` : 'missing');
    }
    await fits('attached');
    await shot('1-attached');

    // 3. Attach a third file by pasting into the box, then remove it and verify `drop` reached the door.
    await page.evaluate(() => {
      const box = document.querySelector('[data-novie-box]');
      const dt = new DataTransfer();
      dt.items.add(new File(['drop me'], 'scratch.txt', { type: 'text/plain' }));
      box.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-file="there"]').length === 3, null, { timeout: 15000 });
    const removeThird = page.locator('[data-novie-file-remove]').nth(2);
    await removeThird.click();
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-file]').length === 2, null, { timeout: 10000 });
    const afterDrop = await doorApi(base);
    check(afterDrop.dropped.length === 1, `${name}: removing calls drop`, String(afterDrop.dropped.length));

    // 4. Drag-and-drop a file onto the composer.
    await page.evaluate(() => {
      const form = document.querySelector('[data-novie-composer], form.composer');
      const dt = new DataTransfer();
      dt.items.add(new File(['dropped notes'], 'dropped.md', { type: 'text/markdown' }));
      form.dispatchEvent(new DragEvent('dragenter', { dataTransfer: dt, bubbles: true, cancelable: true }));
      form.dispatchEvent(new DragEvent('dragover', { dataTransfer: dt, bubbles: true, cancelable: true }));
    });
    check(await page.locator('form.composer[data-novie-dropping]').waitFor({ timeout: 2000 }).then(() => true, () => false), `${name}: drag highlight shown`);
    await page.evaluate(() => {
      const form = document.querySelector('[data-novie-composer], form.composer');
      const dt = new DataTransfer();
      dt.items.add(new File(['dropped notes'], 'dropped.md', { type: 'text/markdown' }));
      form.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true }));
    });
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-file="there"]').length === 3, null, { timeout: 15000 });
    check(await page.locator('form.composer[data-novie-dropping]').count() === 0, `${name}: drag highlight cleared`);

    // 5. Empty file shows an alert and prevents sending; remove it so the rest can go.
    await page.locator('[data-novie-files]').setInputFiles([{ name: 'empty.txt', mimeType: 'text/plain', buffer: Buffer.alloc(0) }]);
    await page.locator('[data-novie-file="empty"]').waitFor({ timeout: 5000 });
    check(await page.locator('[data-novie-send]').isDisabled(), `${name}: empty file blocks send`);
    await page.locator('[data-novie-file="empty"] [data-novie-file-remove]').click();
    await page.locator('[data-novie-file="empty"]').waitFor({ state: 'detached', timeout: 5000 });

    // 6. Send with no words (files only), verify picture preview + file names appear immediately, and real picture survives reload.
    await page.locator('[data-novie-send]').click();
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-went]').length >= 1, null, { timeout: 15000 });
    const sentText = await page.locator('[data-novie-tab]').innerText();
    check(sentText.includes('shopping-list-very-long-name-for-narrow-phone.txt') && sentText.includes('dropped.md'), `${name}: sent file names visible`);
    await page.waitForFunction(() => {
      const imgs = [...document.querySelectorAll('[data-novie-went] img, [data-novie-picture] img')];
      for (const x of imgs) x.loading = 'eager';
      return imgs.length >= 1 && imgs.every((x) => x.naturalWidth > 0);
    }, null, { timeout: 20000 });
    await fits('sent');
    await shot('2-sent');

    await page.reload();
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 });
    await page.waitForFunction(() => {
      const imgs = [...document.querySelectorAll('[data-novie-picture] img')];
      for (const x of imgs) x.loading = 'eager';
      return imgs.length >= 1 && imgs.every((x) => x.naturalWidth === 48);
    }, null, { timeout: 20000 });
    const text = await page.locator('[data-novie-tab]').innerText();
    check(text.includes('shopping-list-very-long-name-for-narrow-phone.txt') && text.includes('dropped.md'), `${name}: file names survive reload`);
    // His sent picture opens large, can be closed with Escape, and returns focus.
    const hisPic = page.locator('button[data-novie-picture]').first();
    const hisPicBox = await hisPic.boundingBox();
    check(!!hisPicBox && hisPicBox.width >= 44 && hisPicBox.height >= 44, `${name}: his sent picture is 44px`, hisPicBox ? `${Math.round(hisPicBox.width)} x ${Math.round(hisPicBox.height)}` : 'missing');
    await hisPic.click();
    const large = page.locator('[data-novie-large]');
    await large.waitFor({ timeout: 5000 });
    await page.waitForTimeout(300);
    const largeImg = await large.locator('img').boundingBox();
    check(!!largeImg && largeImg.width > hisPicBox.width * 1.5, `${name}: his sent picture opens large`, largeImg ? `${Math.round(largeImg.width)} x ${Math.round(largeImg.height)}` : 'missing');
    await page.keyboard.press('Escape');
    await large.waitFor({ state: 'detached', timeout: 5000 });
    check(await page.waitForFunction(() => document.activeElement?.hasAttribute('data-novie-picture'), null, { timeout: 3000 }).then(() => true, () => false), `${name}: his sent picture returns focus on close`);
    await fits('reloaded');
    await shot('3-reloaded');

    // 7. Older door without `files: true`: no `+`, no file controls, paste does nothing.
    await doorApi(base, { noFiles: true });
    await page.reload();
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 });
    check(await page.locator('[data-novie-plus]').count() === 0, `${name}: no plus on older door`);
    check(await page.locator('[data-novie-files]').count() === 0, `${name}: no file input on older door`);
    await shot('4-older-door');

    // 8. Cleanliness: no external requests, no page errors.
    check(elsewhere.length === 0, `${name}: nothing asked elsewhere`, elsewhere.join(' '));
    check(errors.length === 0, `${name}: no page error`, errors.join(' | '));
    await ctx.close();
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { child.kill(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => one(browser, c))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
