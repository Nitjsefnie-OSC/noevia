#!/usr/bin/env node
// Browser proof for web#365: Back with Settings open closes Settings and stays in the chat. Real browser history at 1280x800 and 390x844 (touch).
// Synthetic data only.
//   npm run build && QA_SHOTS=<dir> node qa/v2-settings-back-365.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31865);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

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

const FIRST = 'A long synthetic reply about tide pools.';
const END = 'That is the end of this long synthetic reply.';
const INTERRUPTED = 'This reply was interrupted before it finished.';
const CSRF = 'qa-csrf-365';

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
const qa = async () => (await fetch(`${BASE}/api/qa-detach`)).json();

async function signIn(p, username) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }); }
}

// A new chat in Chat mode; send and wait for the first words of the reply. A fresh phone page can swallow the first tap while it settles (as in
// qa/v2-web-source-links-307.cjs), so the send is retried until the message shows. Returns the chat id.
async function startLongReply(p, tap, text) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  const trigger = p.locator('[data-mode-trigger="codeTask"]:visible');
  if (await trigger.count()) { await tap(trigger.first()); await tap(p.getByRole('menuitem', { name: 'Chat' })); await p.locator('[data-mode-trigger="chat"]:visible').waitFor({ timeout: 10000 }); }
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) { await tap(radio.first()); await p.locator('[role="radio"][data-mode="chat"][aria-checked="true"]:visible').waitFor({ timeout: 10000 }); }
  await p.locator('textarea[aria-label="Message"]:visible').fill(text);
  let sent = false;
  for (let i = 0; i < 3 && !sent; i++) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ state: 'visible', timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error('the message was not sent');
  await p.locator('[data-role="assistant"]', { hasText: FIRST }).last().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  return decodeURIComponent(new URL(p.url()).hash.replace(/^#\/chat\//, ''));
}

const onSettings = async (p) => (await p.evaluate(() => window.location.hash)).startsWith('#/settings');
const hashOf = (p) => p.evaluate(() => window.location.hash);
const back = async (p) => { await p.goBack(); await p.waitForTimeout(600); };

async function openSettings(p, phone) {
  // L38 PR 3: Settings is the profile button's menu (on a phone, the profile button in the More sheet).
  if (phone) await p.locator('nav[aria-label] button', { hasText: 'More' }).tap();
  const profile = p.locator('[data-profile-button]:visible').first();
  if (phone) await profile.tap(); else await profile.click();
  const item = p.getByRole('menuitem', { name: 'Settings', exact: true });
  if (phone) await item.tap(); else await item.click();
  // Settings is a page, not a dialog: the address becomes #/settings and the chat is no longer on screen. Escape (or Back) leaves it.
  await p.waitForFunction(() => window.location.hash.startsWith('#/settings'), null, { timeout: 15000 });
  await p.locator('h1:visible, h2:visible', { hasText: /Settings|General|Appearance/ }).first().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(700);
}

async function inChat(p, tag, when, id, text) {
  const closed = await p.waitForFunction(() => !window.location.hash.startsWith('#/settings'), null, { timeout: 5000 }).then(() => true, () => false);
  check(closed, `${tag} ${when}: Settings is closed`);
  check((await hashOf(p)) === `#/chat/${id}`, `${tag} ${when}: still the same chat (${await hashOf(p)})`);
  check(await p.locator('[data-role="user"]', { hasText: text }).first().isVisible(), `${tag} ${when}: its message is on screen`);
}

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  const text = 'QA longreply 365: tell me about tide pools';
  const id = await startLongReply(p, tap, text);

  await openSettings(p, phone);
  await shot(p, `365-settings-open-${tag}`);
  check(await onSettings(p), `${tag} open: the address is the Settings page (${await hashOf(p)})`);
  await back(p);
  await shot(p, `365-after-back-${tag}`);
  await inChat(p, tag, 'Back', id, text);

  // Closed with Escape (its own way out): no extra entry is left, so one Back leaves the chat.
  await openSettings(p, phone);
  await p.keyboard.press('Escape');
  await p.waitForTimeout(600);
  await inChat(p, tag, 'Close', id, text);
  await back(p);
  check((await hashOf(p)) !== `#/chat/${id}`, `${tag} Close then Back: leaves the chat at once (${await hashOf(p) || 'home'})`);

  // A reload with Settings open leaves no dead Back press.
  await p.goForward();
  await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ state: 'visible', timeout: 10000 });
  await openSettings(p, phone);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('h1:visible, h2:visible', { hasText: /Settings|General|Appearance/ }).first().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(600);
  check(await onSettings(p), `${tag} reload: Settings is still open (${await hashOf(p)})`);
  await back(p);
  await inChat(p, tag, 'reload then Back', id, text);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  await ctx.addCookies([{ name: 'noevia_csrf', value: CSRF, url: BASE }]);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `365-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
    console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
    throw e;
  } finally { await ctx.close(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme: 'light' }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }]) {
      const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_DETACH: 'kept' }, stdio: 'ignore' });
      try {
        await waitUp();
        await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
        await runViewport(browser, opts);
      } catch (e) {
        fail(`${opts.colorScheme}-${opts.viewport.width}: ${e.stack || e.message}`);
      } finally {
        server.kill();
        await new Promise((r) => server.once('exit', r));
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
