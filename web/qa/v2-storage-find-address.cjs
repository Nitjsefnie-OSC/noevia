#!/usr/bin/env node
// Playwright check + pictures for sbstndalton/noevia#4500: Settings > Integrations > Storage, WebDAV: "Find my address" fills the address field
// from the storage server's own answer, only when pressed, and saves nothing. Synthetic data (v2-stub-server.cjs), the answers are made up here.
//   npm run build && QA_SHOTS=<dir> node qa/v2-storage-find-address.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const FOUND = 'https://cloud.qa.invalid/dav/spaces/0b7c1f52-made-up-space-address-that-is-long$2f9e';
const SPACE = '**/api/integrations/storage/space';

async function run(browser, [w, h, touch], scheme) {
  const at = `${w}-${scheme}`;
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, isMobile: !!touch, hasTouch: !!touch });
  const p = await ctx.newPage();
  const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.waitForTimeout(250); await p.screenshot({ path: path.join(SHOTS, `${name}-${at}.png`) }); } };
  try {
    await ctx.addInitScript((t) => localStorage.setItem('noevia.v2.theme', JSON.stringify(t)), scheme);
    await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
    const asked = [], puts = [];
    p.on('request', (r) => { if (r.url().endsWith('/storage/space')) asked.push(r.postDataJSON()); if (r.method() === 'PUT' && r.url().endsWith('/api/integrations/storage')) puts.push(r.postDataJSON()); });
    // Its own copy of the saved connection, so the views can run side by side.
    let saved = { kind: 'webdav', baseUrl: 'https://cloud.qa.invalid/dav', username: 'qa', corpusRoot: 'Notes', secretConfigured: true };
    await p.route('**/api/integrations/storage', (r) => { if (r.request().method() === 'PUT') { const { secret: _s, ...b } = r.request().postDataJSON(); saved = { ...b, secretConfigured: true }; } return r.fulfill({ json: saved }); });
    let reply = { status: 200, json: { webDavUrl: FOUND } }, hold = Promise.resolve();
    await p.route(SPACE, async (r) => { await hold; await r.fulfill(reply); });
    const button = (name) => p.getByRole('button', { name, exact: true });
    await p.goto(`${BASE}/ui-v2.html#/settings/integrations`);
    if (!await button('Change connection').waitFor({ timeout: 6000 }).then(() => true, () => false)) await p.getByRole('button', { name: /Integrations|Storage/ }).last().click();
    await button('Change connection').click();
    const field = p.getByLabel('WebDAV address');
    const password = p.locator('input[type="password"]');
    await password.fill('qa-made-up');
    const find = button('Find my address');
    await find.scrollIntoViewIfNeeded();
    const [f, b] = [await field.boundingBox(), await find.boundingBox()];
    check(b.height >= (touch ? 44 : 32) && b.x + b.width <= w && f.width >= 200, `${at}: the button is a full target and the field keeps its room (${Math.round(f.width)} wide, button ${Math.round(b.width)}x${Math.round(b.height)})`);
    check(w < 700 || Math.abs(b.y + b.height - f.y - f.height) < 2, `${at}: beside the field on a wide screen`);
    check(asked.length === 0, `${at}: nothing is looked up before the press`);
    await shot('1-form');
    let go; hold = new Promise((r) => { go = r; });
    await find.click();
    await button('Looking…').waitFor(); await shot('2-looking'); go();
    await p.getByText('Address filled in. Press Save to keep it.').waitFor({ timeout: 4000 });
    check(await field.inputValue() === FOUND && await password.inputValue() === 'qa-made-up' && puts.length === 0, `${at}: the address field is filled, the rest is as typed, nothing is saved`);
    check(asked.length === 1 && asked[0].secret === 'qa-made-up' && asked[0].useSavedSecret === false, `${at}: one question, with the typed login`);
    check(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${at}: nothing scrolls sideways`);
    await shot('3-found');
    const elsewhere = p.locator('[data-storage-elsewhere]');
    check(await elsewhere.isVisible(), `${at}: says that the new address is another place`);
    await elsewhere.scrollIntoViewIfNeeded(); await shot('3b-elsewhere'); await find.scrollIntoViewIfNeeded();
    for (const [status, json, words, name] of [
      [404, { error: 'raw', code: 'storageSpaceNotOffered' }, /does not say what your address is/, '4-none'],
      [400, { error: 'raw', code: 'storageLoginRejected' }, /did not accept that username and password/, '5-refused'],
      [502, { error: 'the storage server could not be reached' }, /could not be reached/, '6-unreachable'],
    ]) {
      reply = { status, json };
      await find.click();
      check(await p.getByRole('alert').filter({ hasText: words }).waitFor({ timeout: 4000 }).then(() => true, () => false), `${at}: ${name.slice(2)} is said in plain words`);
      await shot(name);
    }
    await button('Save').click();
    await p.getByText('Saved.', { exact: true }).waitFor({ timeout: 5000 });
    check(puts.length === 1 && puts[0].baseUrl === FOUND, `${at}: Save keeps the found address`);
  } catch (e) { check(false, `${at}: ${e.message.split('\n')[0]}`); await shot('z-failed'); } finally { await ctx.close(); }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CONNECT: 'drive' }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { if (i > 100) throw new Error('stub server did not start'); } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await Promise.all(['light', 'dark'].map(async (scheme) => { for (const v of [[390, 844, true], [1280, 720], [1440, 900], [568, 320, true], [820, 1180, true]]) await run(browser, v, scheme); }));
  } catch (e) { check(false, `run threw: ${e.message}`); } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-storage-find-address: all checks passed');
  process.exit(failed ? 1 : 0);
})();
