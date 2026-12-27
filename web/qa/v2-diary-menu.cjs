#!/usr/bin/env node
// The Diary's sections are entries of its menu, not a row of tabs. Playwright against the built app and the synthetic stub server (made-up entries only), phone
// with touch and computer, dark and light: the menu lists Journal, Files and Extras (Sharing only for a Diary on this server) and marks the open one, the page
// names it, a half-written entry survives a visit to another section, old addresses land in Settings and Back returns to the Diary, and a storage warning
// shows in the Diary by itself with a button to the storage card in Settings.
//   npm run build && QA_SHOTS=<dir> node qa/v2-diary-menu.cjs      (QA_SHOTS_ONLY=1: pictures without checks, for an older build given in QA_DIST)
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ONLY = process.env.QA_SHOTS_ONLY === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (ONLY) return; if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
};

async function startStub(port, env) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: ['ignore', 'ignore', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

const IPHONE = { viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true };
async function open(browser, base, opts) {
  const ctx = await browser.newContext({ timezoneId: 'UTC', locale: 'en-GB', ...opts });
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  // With nothing saved the app opens dark whatever the system says, so the theme is chosen here.
  await ctx.addInitScript((theme) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(theme)); } catch { /* about:blank */ } }, opts.colorScheme || 'dark');
  const p = await ctx.newPage();
  p.on('pageerror', (e) => check(false, `page error: ${e.message}`));
  // The iPhone's top and bottom strips, where this Chromium can pretend to have them.
  if (opts.isMobile) { const cdp = await ctx.newCDPSession(p); await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 59, bottom: 34 } }).catch(() => undefined); }
  return { ctx, p };
}
const goTo = async (p, base, hash, wait) => { await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html${hash}`); await p.locator(wait).first().waitFor({ state: 'visible', timeout: 15000 }); await p.waitForTimeout(700); };

const MENU = '[data-rail-list="diary"]';
const rows = (p) => p.locator(`${MENU} button`).evaluateAll((els) => els.map((e) => `${e.textContent.trim()}${e.getAttribute('aria-current') === 'page' ? '*' : ''}`));
const heading = (p) => p.locator('[data-diary-heading]').innerText();
const sideways = (p) => p.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);

async function phone(browser, base, colorScheme) {
  const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme });
  const tag = `phone-${colorScheme}`;
  await goTo(p, base, '#/diary', '.diary-head');
  await shot(p, `${tag}-journal`);
  await p.locator('[data-menu-button]').first().tap();
  await p.locator(MENU).waitFor();
  await p.waitForTimeout(500);
  await shot(p, `${tag}-menu`);
  if (ONLY) { await goTo(p, base, '#/diary/files', '.diary-head'); await shot(p, `${tag}-files`); await ctx.close(); return; }
  check((await rows(p)).join() === 'Journal*,Files,Extras', `${tag}: the menu: ${await rows(p)}`);
  check((await p.locator(`${MENU} button`).evaluateAll((e) => e.map((b) => b.getBoundingClientRect().height))).every((h) => h >= 44), `${tag}: every entry is at least 44 px high`);
  await p.locator(`${MENU} button`, { hasText: 'Files' }).tap();
  await p.waitForTimeout(900);
  check(await heading(p) === 'Files' && await p.locator('[role="tab"]').count() === 0 && !(await sideways(p)), `${tag}: Files opens, the page says so, no row of tabs`);
  await shot(p, `${tag}-files`);
  await goTo(p, base, '#/diary/extras', '.diary-head');
  check(await heading(p) === 'Extras', `${tag}: Extras by its old address`);
  await shot(p, `${tag}-extras`);
  await goTo(p, base, '#/diary/storage', '[data-diary-kept] section');
  await p.waitForTimeout(500);
  await shot(p, `${tag}-settings-storage`);
  check(!(await sideways(p)), `${tag}: the old Storage address opens the storage card in Settings`);
  await p.goBack();
  await p.waitForTimeout(700);
  check(await p.evaluate(() => location.hash) === '#/diary', `${tag}: Back returns to the Diary`);
  await goTo(p, base, '#/diary/sharing', '[data-diary-access]');
  await p.locator('[data-diary-access]').scrollIntoViewIfNeeded();
  await shot(p, `${tag}-settings-access`);
  check(await p.getByRole('button', { name: 'Revoke Diary on my phone' }).count() === 1, `${tag}: the old Sharing address opens Devices, with the app that has access and Revoke`);
  check(await p.locator('[data-diary-access] h2').innerText() === 'Diary connectors' && !(await sideways(p)), `${tag}: the list says that it is the Diary's`);
  await ctx.close();
}

async function computer(browser, base, colorScheme) {
  const { ctx, p } = await open(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme });
  const tag = `computer-${colorScheme}`;
  await goTo(p, base, '#/diary', '.diary-head');
  await shot(p, `${tag}-journal`);
  if (!ONLY) {
    check((await rows(p)).join() === 'Journal*,Files,Extras', `${tag}: the menu: ${await rows(p)}`);
    const box = p.locator('textarea[aria-label="Diary entry"]').first();
    await box.fill('Half a made-up line');
    await p.locator(`${MENU} button`, { hasText: 'Extras' }).click();
    await p.waitForTimeout(400);
    check(await heading(p) === 'Extras' && !(await box.isVisible()), `${tag}: Extras opens`);
    await p.locator(`${MENU} button`, { hasText: 'Journal' }).click();
    check(await box.inputValue() === 'Half a made-up line', `${tag}: a half-written entry is still there`);
  }
  await goTo(p, base, '#/diary/files', '.diary-head');
  await shot(p, `${tag}-files`);
  if (!ONLY) { await goTo(p, base, '#/diary/storage', '[data-diary-kept] section'); await shot(p, `${tag}-settings-storage`); }
  await ctx.close();
}

async function onThisServer(browser, base) {
  const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme: 'dark' });
  await goTo(p, base, '#/diary/sharing', '[data-diary-section="sharing"]');
  check(await heading(p) === 'Sharing', 'a Diary on this server: Sharing opens as before');
  const note = p.getByRole('note').filter({ hasText: 'original storage' });
  await shot(p, 'phone-dark-local-sharing');
  await note.getByRole('button').tap();
  await p.locator('[data-diary-kept]').getByRole('button', { name: 'Look at the files to copy' }).waitFor();
  check(true, 'a Diary on this server: the copy offer shows in the Diary and its button opens it in Settings');
  await shot(p, 'phone-dark-local-copy-offer');
  await ctx.close();
}

async function warning(browser, base) {
  const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme: 'dark' });
  await goTo(p, base, '#/diary', '[role="alert"]');
  await shot(p, 'phone-dark-warning');
  await p.getByRole('alert').first().getByRole('button').last().tap();
  await p.locator('[data-diary-kept] section').waitFor();
  check(/integrations|accounts/.test(await p.evaluate(() => location.hash)), 'a failing backup: the warning shows by itself and its button opens Settings');
  await shot(p, 'phone-dark-warning-settings');
  await ctx.close();
}

/** The other sizes the UI gates name: a phone on its side, a tablet and a small computer window. */
async function otherSizes(browser, base) {
  for (const [name, opts] of [['568x320', { ...IPHONE, viewport: { width: 568, height: 320 } }], ['820x1180', { viewport: { width: 820, height: 1180 }, hasTouch: true }], ['1280x720', { viewport: { width: 1280, height: 720 } }]]) {
    const { ctx, p } = await open(browser, base, { ...opts, colorScheme: 'dark' });
    await goTo(p, base, '#/diary', '.diary-head');
    check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${name}: nothing sideways`);
    await shot(p, `size-${name}`);
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}: run npm run build first`); process.exit(1); }
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const run = async (port, env, fns) => {
    const server = await startStub(port, env);
    try { for (const fn of fns) await fn(`http://127.0.0.1:${port}`).catch((e) => { failed++; console.log(`FAIL: ${e.stack || e.message}`); }); } finally { server.kill(); }
  };
  await run(takePort(), { QA_DIARY_OTD: 'cards' }, [(b) => phone(browser, b, 'dark'), (b) => phone(browser, b, 'light'), (b) => computer(browser, b, 'dark'), (b) => computer(browser, b, 'light'), ...(ONLY ? [] : [(b) => otherSizes(browser, b)])]);
  if (!ONLY) await run(takePort(), { QA_STORAGE: 'legacy' }, [(b) => onThisServer(browser, b)]);
  if (!ONLY) await run(takePort(), { QA_STORAGE: 'backup-failed' }, [(b) => warning(browser, b)]);
  await browser.close();
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
