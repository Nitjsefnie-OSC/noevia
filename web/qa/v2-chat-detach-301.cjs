#!/usr/bin/env node
// Playwright verification + screenshots for web#301 (client half of noevia-rs#918; server contract noevia-rs PR #931) at 1280x800 and 390x844
// (touch). The stub runs with QA_DETACH=kept, as noevia-rs does for a native chat turn sent with `x-noevia-detach: 1`: the reply streams on after the
// page goes away and the server appends it after the turn's user message (qa/v2-stub-server.cjs, GET /api/qa-detach). Each case sends a message
// with 'longreply' (a reply that streams for ~18 s):
//   1. in-app leave: mid-reply the page goes to Projects and comes back; the whole reply shows, with no interrupted mark, and the chat's history was
//      saved exactly once (the user message: the reply is the server's save).
//   2. reload: mid-reply the page reloads; the reply so far shows as still being written, then the whole saved reply, no interrupted mark, one save.
//   3. Stop: Stop on the kept turn sends POST /api/chat/stop {chatId}; the server's reply so far shows with the interrupted mark; one save.
// A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-chat-detach-301.cjs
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
// The stub sets no CSRF cookie; this one shows the stop request carries the session's token as every other write does (apiFetch).
const CSRF = 'qa-csrf-301'.padEnd(43, 'x'); // the shape the page accepts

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

/** The chat's history saves and the server's appends, once the turn has ended on the server. */
async function settled(chatId) {
  for (let i = 0; i < 200; i++) {
    const s = await qa();
    if (!s.running.includes(chatId)) {
      await new Promise((r) => setTimeout(r, 1500)); // a late client save would land by now
      const t = await qa();
      return { posts: t.posts[chatId] || [], appends: t.appends.filter((a) => a.chatId === chatId), stops: t.stops.filter((x) => x.chatId === chatId) };
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`the kept turn of ${chatId} never ended`);
}

async function wholeReply(p, tag, when) {
  const reply = p.locator('[data-role="assistant"]', { hasText: END }).last();
  await reply.waitFor({ state: 'visible', timeout: 40000 });
  const text = await reply.innerText();
  check(text.includes(FIRST) && text.includes(END), `${tag} ${when}: the whole reply shows`);
  check(!(await p.locator('[data-role="assistant"]', { hasText: INTERRUPTED }).count()), `${tag} ${when}: no interrupted mark`);
  check(!(await p.locator('[data-kept-running]').count()), `${tag} ${when}: no "still writing" line once saved`);
  const fits = await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  check(fits, `${tag} ${when}: the page does not scroll sideways`);
  await reply.evaluate((el) => el.scrollIntoView({ block: 'end' }));
}

function oneSave(saves, tag, when, { interrupted = false } = {}) {
  const { posts, appends } = saves;
  check(posts.length === 1 && posts[0].lastRole === 'user', `${tag} ${when}: exactly one history save, the user message (${posts.map((x) => x.lastRole).join(', ') || 'none'})`);
  const saved = appends.filter((a) => a.result === 'saved');
  check(saved.length === 1 && saved[0].interrupted === interrupted, `${tag} ${when}: the server saved the reply once${interrupted ? ', marked interrupted' : ''} (${JSON.stringify(appends)})`);
}

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');

  // 1. Leave in the app mid-reply (Projects), come back.
  const a = await startLongReply(p, tap, 'QA longreply 301 in-app: tell me about tide pools');
  await shot(p, `detach301-streaming-${tag}`);
  await p.evaluate(() => { window.location.hash = '#/projects'; });
  await p.waitForFunction(() => !document.querySelector('[data-role="assistant"]'), null, { timeout: 10000 });
  await p.waitForTimeout(2500);
  await shot(p, `detach301-away-projects-${tag}`);
  await p.evaluate((id) => { window.location.hash = `#/chat/${encodeURIComponent(id)}`; }, a);
  await wholeReply(p, tag, 'in-app return');
  await shot(p, `detach301-inapp-return-${tag}`);
  oneSave(await settled(a), tag, 'in-app return');

  // 2. Reload mid-reply.
  const b = await startLongReply(p, tap, 'QA longreply 301 reload: tell me about tide pools');
  await p.reload({ waitUntil: 'domcontentloaded' });
  const running = await p.locator('[data-kept-running]').first().waitFor({ state: 'visible', timeout: 10000 }).then(() => true, () => false);
  check(running, `${tag} reload: the reply so far shows as still being written`);
  if (running) {
    const partial = await p.locator('[data-role="assistant"]').last().innerText();
    check(partial.includes(FIRST), `${tag} reload: the reply so far is shown meanwhile`);
    await shot(p, `detach301-reload-running-${tag}`);
  }
  await wholeReply(p, tag, 'reload');
  await shot(p, `detach301-reload-saved-${tag}`);
  oneSave(await settled(b), tag, 'reload');

  // 3. Stop on the kept turn.
  const c = await startLongReply(p, tap, 'QA longreply 301 stop: tell me about tide pools');
  await tap(p.locator('button[aria-label="Stop generating"]:visible'));
  const mark = p.locator('[data-role="assistant"]', { hasText: INTERRUPTED }).last();
  await mark.waitFor({ state: 'visible', timeout: 20000 });
  await mark.evaluate((el) => el.scrollIntoView({ block: 'end' }));
  await shot(p, `detach301-stop-${tag}`);
  const saves = await settled(c);
  check(saves.stops.length === 1 && saves.stops[0].running === true && saves.stops[0].csrf === CSRF, `${tag} stop: POST /api/chat/stop {chatId} with the CSRF header ended the running turn (${JSON.stringify(saves.stops)})`);
  check(!(await mark.innerText()).includes(END), `${tag} stop: the reply ended where it was stopped`);
  oneSave(saves, tag, 'stop', { interrupted: true });
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  await ctx.addCookies([{ name: 'cowork_csrf', value: CSRF, url: BASE }]);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `detach301-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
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
