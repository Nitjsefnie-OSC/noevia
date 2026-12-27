#!/usr/bin/env node
// Playwright check + pictures for sbstndalton/noevia#4540: Settings > Integrations > Storage lists the folders that were the Diary folder before;
// each stays private until the person says otherwise, asked twice. Synthetic data (v2-stub-server.cjs), the answers are made up here.
//   npm run build && QA_SHOTS=<dir> node qa/v2-storage-former-folders.cjs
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
const LONG = 'Documents/A folder with quite a long made-up name/Another one below it/Notebook 2031';
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function run(browser, [w, h, touch], scheme) {
  const at = `${w}-${scheme}`;
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, isMobile: !!touch, hasTouch: !!touch });
  const p = await ctx.newPage();
  const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.waitForTimeout(250); await p.screenshot({ path: path.join(SHOTS, `${name}-${at}.png`) }); } };
  try {
    await ctx.addInitScript((t) => localStorage.setItem('noevia.v2.theme', JSON.stringify(t)), scheme);
    await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
    let saved = { kind: 'webdav', baseUrl: 'https://cloud.qa.invalid/dav', username: 'qa', corpusRoot: 'Notes', secretConfigured: true, formerFolders: [{ id: '1', name: 'Old/Diary', all: false }, { id: '2', name: LONG, all: false }, { id: '3', name: '', all: true }] };
    const asked = [];
    await p.route('**/api/integrations/storage', (r) => r.fulfill({ json: saved }));
    await p.route('**/api/integrations/storage/former-folder', (r) => { const { id } = r.request().postDataJSON(); asked.push(id); saved = { ...saved, formerFolders: saved.formerFolders.filter((f) => f.id !== id) }; return r.fulfill({ json: saved }); });
    await p.goto(`${BASE}/ui-v2.html#/settings/integrations`);
    const box = p.locator('[data-storage-former]');
    if (!await box.waitFor({ timeout: 6000 }).then(() => true, () => false)) { await p.getByRole('button', { name: /Integrations|Storage/ }).last().click(); await box.waitFor({ timeout: 6000 }); }
    await box.scrollIntoViewIfNeeded();
    const open = p.getByRole('button', { name: 'Make ordinary: Old/Diary' });
    const b = await open.boundingBox();
    check(b.height >= (touch ? 44 : 28) && b.x + b.width <= w, `${at}: the button is a full target (${Math.round(b.width)}x${Math.round(b.height)})`);
    check(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${at}: nothing scrolls sideways`);
    await shot('1-list');
    await open.click();
    const dialog = p.getByRole('alertdialog');
    await dialog.waitFor(); await shot('2-asked');
    check(asked.length === 0, `${at}: the first press changes nothing`);
    await dialog.getByRole('button', { name: 'Make ordinary' }).click();
    await p.getByText('“Old/Diary” is ordinary now.').waitFor({ timeout: 4000 });
    check(asked.join() === '1' && await open.count() === 0 && await box.getByText(LONG, { exact: true }).isVisible(), `${at}: that folder is gone from the list, the other stays`);
    await box.scrollIntoViewIfNeeded(); await shot('3-done');
  } catch (e) { check(false, `${at}: ${e.message.split('\n')[0]}`); await shot('z-failed'); } finally { await ctx.close(); }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CONNECT: 'drive' }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { if (i > 100) throw new Error('stub server did not start'); } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await Promise.all(['light', 'dark'].map(async (scheme) => { for (const v of [[390, 844, true], [1280, 720], [320, 568, true]]) await run(browser, v, scheme); }));
  } catch (e) { check(false, `run threw: ${e.message}`); } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-storage-former-folders: all checks passed');
  process.exit(failed ? 1 : 0);
})();
