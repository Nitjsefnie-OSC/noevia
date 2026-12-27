#!/usr/bin/env node
// Playwright check + pictures: Settings > Integrations > Storage. The Diary folder is picked from a list with no password; the connection form keeps
// the saved password or asks for it; failures say what to do. Phone 390 and computer 1440, light and dark. Synthetic data (v2-stub-server.cjs).
//   npm run build && QA_SHOTS=<dir> node qa/v2-storage-folder.cjs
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
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.waitForTimeout(250); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };
const FILES = /\/api\/integrations\/storage\/files/;
const PANEL = '[data-storage-folder]';
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CONNECT: 'drive' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [w, h, scheme] of [[390, 844, 'light'], [390, 844, 'dark'], [1440, 900, 'light'], [1440, 900, 'dark']]) {
      const at = `${w}-${scheme}`;
      const phone = w < 700;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme, deviceScaleFactor: 2, isMobile: phone, hasTouch: phone });
      await ctx.addInitScript((t) => localStorage.setItem('noevia.v2.theme', JSON.stringify(t)), scheme);
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      const puts = [];
      p.on('request', (r) => { if (r.method() === 'PUT' && r.url().endsWith('/api/integrations/storage')) puts.push(r.postDataJSON()); });
      // Every round starts from the same saved connection.
      const csrf = (await ctx.cookies()).find((c) => /csrf/.test(c.name))?.value || '';
      await ctx.request.put(`${BASE}/api/integrations/storage`, { headers: { 'X-CSRF-Token': csrf, Origin: BASE }, data: { kind: 'webdav', baseUrl: 'https://cloud.qa.invalid/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secret: 'qa-made-up' } });
      const button = (name) => p.getByRole('button', { name, exact: true });
      await p.goto(`${BASE}/ui-v2.html#/settings/integrations`);
      if (!await button('Change folder').waitFor({ timeout: 8000 }).then(() => true, () => false)) await p.getByRole('button', { name: /Integrations|Storage/ }).last().click();
      await button('Change folder').waitFor({ timeout: 8000 });
      await button('Change folder').scrollIntoViewIfNeeded();
      await shot(p, `1-closed-${at}`);
      await button('Change folder').click();
      await p.locator(`${PANEL} li`).first().waitFor();
      check(await p.locator(`${PANEL} input`).count() === 0 && await p.locator('input[type="password"]').count() === 0, `${at}: no address and no password asked`);
      check((await p.locator(`${PANEL} li`).allInnerTexts()).join('|').replace(/\s+/g, ' ') === 'Diary In use now|Journal 2027', `${at}: the folders beside the one in use, no files`);
      const small = await p.evaluate((s) => [...document.querySelectorAll(`${s} button`)].map((e) => [e.textContent || e.getAttribute('aria-label'), e.getBoundingClientRect()]).filter(([, r]) => r.height < 44).map(([n]) => n), PANEL);
      check(!phone || small.length === 0, `${at}: every control in the list is 44 px high (${small.join(', ')})`);
      check(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${at}: nothing scrolls sideways`);
      await p.locator(PANEL).scrollIntoViewIfNeeded(); await shot(p, `2-list-${at}`);
      await button('Up one folder').press('Enter');
      await p.locator(`${PANEL} li`).nth(2).waitFor();
      check(await p.evaluate(() => document.activeElement?.getAttribute('data-storage-open')) === '', `${at}: the keyboard stays in the list after going up`);
      check(await p.getByRole('button', { name: /^Use / }).count() === 0, `${at}: the whole storage cannot be chosen`);
      await shot(p, `3-top-${at}`);
      // Slow, then each failure in plain words.
      let hold; const held = new Promise((r) => { hold = r; });
      await p.route(FILES, async (r) => { await held; await r.fulfill({ status: 502, json: { error: 'storage returned 403' } }); });
      await p.locator(`${PANEL} li button`, { hasText: 'Notes' }).click();
      await p.getByText('Loading folders…').waitFor(); await shot(p, `4-loading-${at}`); hold();
      await p.getByText(/this account may not open that folder/).waitFor(); await shot(p, `5-no-permission-${at}`);
      for (const [error, words] of [['storage returned 401', /no longer accepts the saved sign-in/], ['storage returned 404', /That folder is not there/], ['the storage server could not be reached', /could not be reached/]]) {
        await p.unroute(FILES); await p.route(FILES, (r) => r.fulfill({ status: 502, json: { error } }));
        await button('Try again').click();
        check(await p.locator(`${PANEL} [role="alert"]`).filter({ hasText: words }).waitFor({ timeout: 4000 }).then(() => true, () => false), `${at}: "${error}" is said in plain words`);
      }
      await shot(p, `6-unreachable-${at}`);
      await p.unroute(FILES);
      await button('Up one folder').click(); await p.locator(`${PANEL} li button`, { hasText: 'Noevia' }).click();
      await p.locator(`${PANEL} li button`, { hasText: 'Journal 2027' }).click();
      await p.getByText('There are no folders in here.').waitFor(); await shot(p, `7-chosen-${at}`);
      await button('Use “Journal 2027”').click();
      await p.getByText('Saved. The Diary now uses Noevia/Journal 2027.').waitFor({ timeout: 5000 });
      check(puts.length === 1 && puts[0].corpusRoot === 'Noevia/Journal 2027' && !puts[0].secret, `${at}: one save, the new folder, no password`);
      await shot(p, `8-saved-${at}`);
      await button('Change connection').click();
      await p.getByText('One is saved already. Leave this empty to keep it.').waitFor(); await p.locator('input[type="password"]').scrollIntoViewIfNeeded(); await shot(p, `9-connection-${at}`);
      await button('Save').click(); await p.getByText('Saved.', { exact: true }).waitFor({ timeout: 5000 });
      check(puts.length === 2 && !puts[1].secret, `${at}: the connection saves with the password box empty`);
      await p.getByLabel('Username', { exact: false }).last().fill('someone-else');
      await button('Save').click();
      check(await p.getByRole('alert').filter({ hasText: /Enter it again/ }).count() === 1 && puts.length === 2, `${at}: another username asks for the password and sends nothing`);
      await p.getByRole('alert').scrollIntoViewIfNeeded(); await shot(p, `10-asks-${at}`);
      const says = async () => (await p.locator('[data-storage-elsewhere]').allInnerTexts()).join(' ');
      check(/moves nothing.*stay where they are now/.test(await says()), `${at}: another account: the form says that nothing moves, before saving`);
      await p.getByLabel('Where to keep files').selectOption('local');
      check(/moves nothing.*forgets the sign-in/.test(await says()), `${at}: this server: also that the old sign-in is forgotten`);
      await p.locator('[data-storage-elsewhere]').scrollIntoViewIfNeeded(); await shot(p, `11-elsewhere-${at}`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-storage-folder: all checks passed');
  process.exit(failed ? 1 : 0);
})();
