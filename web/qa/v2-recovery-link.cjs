#!/usr/bin/env node
// Playwright check for the owner's report "the accounts page with recovery link is broken" (2026-12-04), at 1280x800 and 390x844 (touch),
// light and dark, against the stub server. An administrator makes a recovery link for QA Sam in Settings > Members and copies it; the
// clipboard must hold exactly the link shown. The link is then opened in another tab of the same signed-in browser (where it used to
// vanish into the app): the "Set a new password?" screen shows, the token is off the address and no request carries it. "Sign out and
// continue" reaches the reset form; a fresh signed-out browser reaches it directly; the new password is saved and QA Sam signs in with it.
//   npm run build && QA_SHOTS=<dir> node qa/v2-recovery-link.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const NEW_PASSWORD = 'qa sam new password 1204';

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

/** A catalogue value read from the source, so the check follows the copy. */
function word(area, key) {
  const text = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'i18n', area, 'en-GB.ts'), 'utf8');
  const m = new RegExp(`"${key.replace(/\./g, '\\.')}": ("(?:[^"\\\\]|\\\\.)*")`).exec(text);
  if (!m) throw new Error(`${area}/en-GB has no ${key}`);
  return JSON.parse(m[1]);
}
const auth = (k) => word('auth', k);
const account = (k) => word('account', k);

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
const post = (p, body = {}) => fetch(`${BASE}${p}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
const pageFits = (p) => p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
const heading = (p) => p.locator('h1').first();

async function runViewport(browser, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const login = await post('/api/auth/login/password', { username: 'qa-v2', password: 'qa-v2-password' });
  if (login.status !== 200) throw new Error(`sign-in failed (${login.status})`);
  const ctx = await browser.newContext({ ...opts, permissions: ['clipboard-read', 'clipboard-write'] });
  const fresh = await browser.newContext({ ...opts });
  const errors = (p, where) => p.on('pageerror', (e) => fail(`${tag}: page error (${where}): ${e.message}`));
  const admin = await ctx.newPage();
  errors(admin, 'admin');
  try {
    // ── Make and copy the link ──
    await admin.goto(`${BASE}/ui-v2.html#/settings/members`);
    const make = admin.getByRole('button', { name: account('account.admin.recoveryFor').replace('{name}', 'QA Sam'), exact: true });
    await make.waitFor({ state: 'visible', timeout: 20000 });
    await tap(make);
    const linkBox = admin.getByRole('textbox', { name: account('account.admin.theLink'), exact: true });
    await linkBox.waitFor({ state: 'visible', timeout: 10000 });
    const shown = await linkBox.inputValue();
    const made = new URL(shown);
    check(made.origin === BASE && made.pathname === '/' && made.hash === '' && made.searchParams.get('recovery') === 'qa-recover-u-qa-sam', `${tag}: the link is ${BASE}/?recovery=<token> (${made.pathname}${made.search ? '?…' : ''}${made.hash})`);
    await tap(admin.getByRole('button', { name: account('account.admin.copyLink') }));
    await admin.getByRole('button', { name: word('common', 'common.copied') }).waitFor({ state: 'visible', timeout: 5000 });
    const copied = await admin.evaluate(() => navigator.clipboard.readText());
    check(copied === shown, `${tag}: the clipboard holds exactly the link shown`);
    check(await pageFits(admin), `${tag}: Members does not scroll sideways with the link shown`);
    await shot(admin, `recovery-01-link-copied-${tag}`);

    // ── Open it in another tab of the same signed-in browser ──
    const tab = await ctx.newPage();
    errors(tab, 'signed-in tab');
    const leaks = [];
    tab.on('request', (r) => { if (r.url().includes('qa-recover') && r.url() !== copied) leaks.push(r.url()); else if ((r.postData() || '').includes('qa-recover')) leaks.push(`${r.method()} ${new URL(r.url()).pathname}`); });
    await tab.goto(copied);
    await heading(tab).filter({ hasText: auth('auth.linkSignedIn.recoveryTitle') }).waitFor({ state: 'visible', timeout: 20000 });
    check((await tab.locator('body').innerText()).includes(auth('auth.linkSignedIn.recoveryBody').replaceAll('{name}', 'QA Tester')), `${tag}: the screen says what the link does and who is signed in`);
    check(!tab.url().includes('qa-recover'), `${tag}: the token is off the address (${new URL(tab.url()).pathname}${new URL(tab.url()).search})`);
    check(leaks.length === 0, `${tag}: no request carries the token before the choice (${leaks.join(', ') || 'none'})`);
    check(await pageFits(tab), `${tag}: the choice screen does not scroll sideways`);
    await shot(tab, `recovery-02-signed-in-choice-${tag}`);

    await tap(tab.getByRole('button', { name: auth('auth.linkSignedIn.signOut') }));
    await heading(tab).filter({ hasText: auth('auth.reset.title') }).waitFor({ state: 'visible', timeout: 15000 });
    check(leaks.length === 0, `${tag}: signing out does not send the token`);
    check(await tab.locator('input[type=password]').count() === 1, `${tag}: "Sign out and continue" reaches the reset form`);
    await shot(tab, `recovery-03-reset-form-${tag}`);

    // ── A fresh signed-out browser goes straight to the form ──
    const out = await fresh.newPage();
    errors(out, 'fresh');
    await out.goto(copied);
    await heading(out).filter({ hasText: auth('auth.reset.title') }).waitFor({ state: 'visible', timeout: 20000 });
    check(await out.locator('input[type=password]').count() === 1, `${tag}: a signed-out browser opens the reset form directly`);
    check(await pageFits(out), `${tag}: the reset form does not scroll sideways`);
    await shot(out, `recovery-04-signed-out-open-${tag}`);

    // ── Save the new password and sign in with it ──
    await tab.locator('input[type=password]').fill(NEW_PASSWORD);
    await tap(tab.locator('button[type=submit]'));
    await tab.getByRole('status').filter({ hasText: auth('auth.session.passwordChanged') }).waitFor({ state: 'visible', timeout: 15000 });
    pass(`${tag}: the new password is saved and the sign-in screen says so`);
    await shot(tab, `recovery-05-password-changed-${tag}`);
    const usePw = tab.getByRole('button', { name: auth('auth.usePasswordInstead') });
    if (await usePw.count()) await tap(usePw);
    await tab.locator('input[autocomplete~="username"]').fill('qa-sam');
    await tab.locator('input[type=password]').fill(NEW_PASSWORD);
    await tap(tab.locator('button[type=submit]'));
    await tab.locator('textarea').first().waitFor({ state: 'visible', timeout: 20000 });
    pass(`${tag}: QA Sam signs in with the new password`);
    await shot(tab, `recovery-06-signed-in-${tag}`);
  } catch (e) {
    fail(`${tag}: ${e.message}`);
    await shot(admin, `recovery-error-${tag}`).catch(() => undefined);
  } finally { await ctx.close(); await fresh.close(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light', 'dark']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
        try {
          await waitUp();
          await runViewport(browser, opts);
        } finally { server.kill(); await new Promise((r) => setTimeout(r, 300)); }
      }
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
