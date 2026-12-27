#!/usr/bin/env node
// Browser proof for web#364: a chat opened in a second tab while its reply is being written follows it and shows the reply without a reload.
// The stub runs with QA_DETACH=kept (as noevia-rs keeps a chat turn) at 1280x800 and 390x844. Synthetic data only.
//   npm run build && QA_SHOTS=<dir> node qa/v2-second-tab-364.cjs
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
const INTERRUPTED = 'That answer broke off halfway.';
const CSRF = 'qa-csrf-364'.padEnd(43, 'x'); // the shape the page accepts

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

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  const id = await startLongReply(p, tap, 'QA longreply 364: tell me about tide pools');

  // The second tab: the same browser, so signed in, with its own (empty) sessionStorage.
  const second = await p.context().newPage();
  second.on('pageerror', (e) => fail(`${tag}: second tab page error: ${e.message}`));
  await second.goto(`${BASE}/ui-v2.html#/chat/${encodeURIComponent(id)}`);
  await second.locator('[data-role="user"]', { hasText: 'QA longreply 364' }).first().waitFor({ state: 'visible', timeout: 15000 });
  const running = await second.locator('[data-kept-running]').first().waitFor({ state: 'visible', timeout: 8000 }).then(() => true, () => false);
  check(running, `${tag} second tab: says the reply is still being written`);
  await shot(second, `364-second-tab-while-answering-${tag}`);
  await settledTurn(id);
  const shown = await second.locator('[data-role="assistant"]', { hasText: END }).last().waitFor({ state: 'visible', timeout: 10000 }).then(() => true, () => false);
  await shot(second, `364-second-tab-after-reply-${tag}`);
  check(shown, `${tag} second tab: the reply shows without a reload`);
  if (shown) await wholeReply(second, tag, 'second tab');
  await wholeReply(p, tag, 'first tab');
  const s = await qa();
  const posts = s.posts[id] || [];
  check(posts.length === 1 && posts[0].lastRole === 'user', `${tag}: only the first tab saved, once (${posts.map((x) => x.lastRole).join(', ') || 'none'})`);
}

async function settledTurn(chatId) {
  for (let i = 0; i < 200; i++) {
    if (!(await qa()).running.includes(chatId)) return;
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`the turn of ${chatId} never ended`);
}

async function wholeReply(p, tag, when) {
  const reply = p.locator('[data-role="assistant"]', { hasText: END }).last();
  await reply.waitFor({ state: 'visible', timeout: 40000 });
  const text = await reply.innerText();
  check(text.includes(FIRST) && text.includes(END), `${tag} ${when}: the whole reply shows`);
  check(!(await p.locator('[data-role="assistant"]', { hasText: INTERRUPTED }).count()), `${tag} ${when}: no interrupted mark`);
  check(!(await p.locator('[data-kept-running]').count()), `${tag} ${when}: no "still writing" line once saved`);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  await ctx.addCookies([{ name: 'cowork_csrf', value: CSRF, url: BASE }]);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `364-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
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
