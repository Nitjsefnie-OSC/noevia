#!/usr/bin/env node
// Browser QA for two-factor sign-in (TOTP), synthetic data only. Starts qa/v2-stub-server.cjs on the build in QA_DIST and drives
// real Chrome with the /api/auth/mfa* and /api/auth/login/* calls answered in the page (the stub has no MFA). It checks the
// Account section (off, set-up with a QR code, recovery codes, on) and the sign-in code step at 1440 and 390 wide.
// Screenshots go to QA_SHOTS (default: the system temp folder; they stay outside the repo). One "PASS: ..." line per check.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31791);
const SHOTS = process.env.QA_SHOTS || path.join(require('node:os').tmpdir(), 'noevia-qa-shots', 'l20-mfa');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };

const SECRET = 'JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP';
const ENROL = { secret: SECRET, otpauthUri: `otpauth://totp/Noevia:qa-v2?secret=${SECRET}&issuer=Noevia&algorithm=SHA1&digits=6&period=30`, issuer: 'Noevia', account: 'qa-v2', algorithm: 'SHA1', digits: 6, period: 30 };
const CODES = ['k3m9q-p2x7a', 'h8d4w-n6t2c', 'r5v1z-b9j3f', 'y7g2s-e4u8m', 'c6l5x-q1a9d', 'w3n8t-k7p2h', 'f9b4j-m5v6r', 'z2e7u-d3c8y', 'a4s9g-h1l6x', 'p8q3n-t5w7k'];

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('the stub server did not start');
}
const json = (route, body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { fail(`${DIST} has no ui-v2.html: run npm run build first`); process.exit(1); }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    for (const [label, width, height] of [['1440', 1440, 900], ['390', 390, 844]]) {
      const ctx = await browser.newContext({ viewport: { width, height }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(`pageerror ${e.message}`));
      let enabled = false; let mfaLogin = false;
      await p.route('**/api/auth/mfa', (r) => json(r, { enabled, pending: false, recoveryRemaining: enabled ? 10 : 0, enabledAt: enabled ? 1760000000 : null }));
      await p.route('**/api/auth/mfa/enroll', (r) => json(r, ENROL));
      await p.route('**/api/auth/mfa/confirm', (r) => { const b = JSON.parse(r.request().postData() || '{}'); if (b.code !== '123456') return json(r, { error: 'That code is not right.' }, 400); enabled = true; return json(r, { enabled: true, recoveryCodes: CODES }); });
      await p.route('**/api/auth/mfa/disable', (r) => { enabled = false; return json(r, { enabled: false, pending: false, recoveryRemaining: 0, enabledAt: null }); });
      await p.route('**/api/auth/login/password', (r) => (mfaLogin ? json(r, { mfaRequired: true, mfaToken: 'qa-token', methods: ['totp', 'recovery'] }) : r.fallback()));
      await p.route('**/api/auth/login/mfa', async (r) => { const b = JSON.parse(r.request().postData() || '{}'); if (b.code !== '123456') return json(r, { error: 'That code is not right.' }, 400); mfaLogin = false; const real = await fetch(`${BASE}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) }); return json(r, await real.json()); });

      await fetch(`${BASE}/api/auth/logout`, { method: 'POST' });
      // Sign-in code step (before the session exists).
      mfaLogin = true;
      await p.goto(BASE + '/');
      await p.waitForSelector('#root *', { timeout: 15000 });
      const use = p.getByRole('button', { name: 'Use a password instead' });
      if (await use.count()) await use.click();
      await p.locator('input[autocomplete^="username"]').fill('qa-v2');
      await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
      await p.locator('button[type=submit]').click();
      await p.waitForSelector('input[name="mfa-code"]', { timeout: 8000 });
      check(true, `${label}: the password step is followed by a code prompt`);
      await shot(p, `${label}-login-code`);
      await p.locator('input[name="mfa-code"]').fill('000000');
      await p.locator('button[type=submit]').click();
      await p.waitForTimeout(600);
      check(await p.locator('input[name="mfa-code"]').count() === 1, `${label}: a wrong code keeps the prompt`);
      await shot(p, `${label}-login-wrong-code`);
      await p.getByRole('button', { name: 'Use a recovery code instead' }).click();
      check(await p.locator('input[name="mfa-recovery"]').count() === 1, `${label}: the recovery-code field appears`);
      await shot(p, `${label}-login-recovery`);
      await p.getByRole('button', { name: 'Use the code from the app instead' }).click();
      await p.locator('input[name="mfa-code"]').fill('123456');
      await p.locator('button[type=submit]').click();
      await p.waitForTimeout(1800);
      const later = p.getByRole('button', { name: 'Set up later' });
      if (await later.count()) { await later.click(); await p.waitForTimeout(800); }

      // Account settings.
      // L38 PR 3: Settings is the profile button's menu (in the rail; on a phone, in the More sheet).
      let profile = p.locator('[data-profile-button]').first();
      if (!(await profile.count()) || !(await profile.isVisible())) { const more = p.getByRole('button', { name: 'More' }); if (await more.count()) await more.click(); profile = p.locator('[data-profile-button]').first(); }
      await profile.click();
      await p.getByRole('menuitem', { name: 'Settings' }).click();
      await p.waitForTimeout(600);
      const account = p.getByRole('button', { name: 'Account', exact: true }).or(p.getByRole('tab', { name: 'Account', exact: true })).or(p.getByRole('link', { name: 'Account', exact: true }));
      if (await account.count()) await account.first().click();
      await p.waitForTimeout(800);
      const section = p.locator('[data-mfa-section]').or(p.getByText('Two-factor sign-in').first());
      await section.first().scrollIntoViewIfNeeded();
      check(await p.getByText('Set up two-factor sign-in').count() > 0, `${label}: Account shows the set-up button while off`);
      await shot(p, `${label}-account-off`);
      await p.getByRole('button', { name: 'Set up two-factor sign-in' }).click();
      await p.waitForSelector('[data-qr]', { timeout: 5000 });
      check(await p.locator('[data-qr] path').count() > 0, `${label}: set-up draws the QR code`);
      await p.locator('[data-qr]').scrollIntoViewIfNeeded();
      await shot(p, `${label}-account-enrol`);
      if (label === '1440') {
        const el = p.locator('[data-qr]').first();
        await el.screenshot({ path: path.join(SHOTS, 'qr-only.png') });
      }
      await p.locator('[data-mfa-enrol] input').first().fill('123456');
      await p.locator('[data-mfa-enrol] button[type=submit]').click();
      await p.waitForSelector('[data-mfa-codes]', { timeout: 5000 });
      check(await p.locator('[data-recovery-code]').count() === 10, `${label}: ten recovery codes are shown once`);
      await shot(p, `${label}-account-recovery-codes`);
      await p.locator('[data-mfa-codes] input[type=checkbox]').check();
      await p.getByRole('button', { name: /^Done$/ }).click();
      await p.waitForTimeout(500);
      check(await p.locator('[data-recovery-code]').count() === 0, `${label}: the codes are gone after Done`);
      await shot(p, `${label}-account-on`);
      await p.getByRole('button', { name: 'Turn off', exact: true }).click();
      await p.waitForSelector('[data-mfa-off]', { timeout: 5000 });
      await shot(p, `${label}-account-turn-off`);
      check(await p.locator('[data-mfa-off]').count() > 0, `${label}: the turn-off form is offered while on`);
      check(errors.length === 0, `${label}: no page errors${errors.length ? ' ' + errors.join('; ') : ''}`);
      await ctx.close();
    }
  } catch (e) {
    fail(`script error: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'QA passed');
  process.exit(failed ? 1 : 0);
})();
