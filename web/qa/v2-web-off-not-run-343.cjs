#!/usr/bin/env node
// Playwright verification + screenshots for web#343 at 1280x800 and 390x844 (touch): with web search pinned Off for the chat in the Tools sheet the stub (QA_WEB_OFF_REFUSE=1)
// refuses a web call with `notRun: true, reason: 'webOff'`; the card header reads "Not run (web search is off)", collapsed and opened, live
// and after a reload. A normal web search still reads "Done". A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-web-off-not-run-343.cjs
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

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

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

const OFF_ANSWER = 'Web search is off, so I could not look that up.';
const CARDS = '[data-steps-list]';
/** The steps of the last reply, opened (A53: the tool rows are in there). */
async function openSteps(p, tap) {
  const toggle = p.locator('[data-live-steps="over"] [data-steps-toggle]').last();
  await toggle.waitFor({ state: 'visible', timeout: 15000 });
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') { await tap(toggle); await p.waitForTimeout(600); }
}
const NOT_RUN = 'Not run (web search is off)';

// Chat mode, then send and wait for the message to show as sent: a fresh phone page can swallow the first tap while it settles (as in
// qa/v2-pb41-polish.cjs).
async function send(p, tap, text, answer) {
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  const trigger = p.locator('[data-mode-trigger="codeTask"]:visible');
  if (await trigger.count()) { await tap(trigger.first()); await tap(p.getByRole('menuitem', { name: 'Chat' })); await p.locator('[data-mode-trigger="chat"]:visible').waitFor({ timeout: 10000 }); }
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) { await tap(radio.first()); await p.locator('[role="radio"][data-mode="chat"][aria-checked="true"]:visible').waitFor({ timeout: 10000 }); }
  await p.locator('textarea[aria-label="Message"]:visible').fill(text);
  const before = await p.locator('[data-role="user"]').count();
  let sent = false;
  for (let i = 0; i < 3 && !sent; i++) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error('the message was not sent');
  await p.locator('[data-role="assistant"]', { hasText: answer }).last().waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('button[aria-label="Send"]').waitFor({ state: 'visible', timeout: 15000 });
}

const card = (p) => p.locator(`${CARDS} li[data-step-call="tavily_search"], ${CARDS} li[data-step-call="web_search"]`).last();
const headerText = (p) => card(p).locator('button').first().innerText();

async function checkRefused(p, tag, tap, when) {
  check((await p.locator('[data-steps-sum]').last().innerText()).includes(NOT_RUN), `${tag} ${when}: the folded line says it too`);
  await openSteps(p, tap);
  await card(p).waitFor({ state: 'visible', timeout: 10000 });
  const h = await headerText(p);
  check(h.includes(NOT_RUN) && !h.includes('Done'), `${tag} ${when}: the refused card header reads "${NOT_RUN}", not Done (${h.replace(/\s+/g, ' ')})`);
  const fits = await card(p).evaluate((el) => el.scrollWidth <= el.clientWidth + 1);
  check(fits, `${tag} ${when}: the header fits the card`);
  await card(p).scrollIntoViewIfNeeded();
  await shot(p, `web343-collapsed-${when}-${tag}`);
  const trigger = card(p).locator('button').first();
  if ((await trigger.getAttribute('aria-expanded')) !== 'true') await tap(trigger);
  await card(p).locator('pre', { hasText: 'was not run' }).waitFor({ state: 'visible', timeout: 10000 });
  check((await headerText(p)).includes(NOT_RUN), `${tag} ${when}: the opened card keeps the not-run state`);
  check(await card(p).locator('a').count() === 0, `${tag} ${when}: a refused call links nothing`);
  await shot(p, `web343-expanded-${when}-${tag}`);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `web343-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
    console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
    throw e;
  } finally { await ctx.close(); }
}

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');

  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  // Web search is decided by the server for each message; here the person pins it Off for this chat in the Tools sheet (L38 PR 7b).
  await tap(p.locator('.composer button[data-control="tools"]'));
  await tap(p.locator('[role="radiogroup"][aria-label="Web search"] [data-choice="off"]'));
  await p.keyboard.press('Escape');
  await send(p, tap, 'QA web343 search the web for the latest news about the Mars rovers', OFF_ANSWER);
  check(((await (await p.request.get(`${BASE}/api/qa-last-chat`)).json()) || {}).webMode === 'off', `${tag}: the turn was sent with web search pinned off`);
  await checkRefused(p, tag, tap, 'live');
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await savedTranscript(p, OFF_ANSWER); // the transcript save after the reply
  await p.reload();
  await p.locator('[data-role="assistant"]', { hasText: OFF_ANSWER }).last().waitFor({ state: 'visible', timeout: 15000 });
  await checkRefused(p, tag, tap, 'reloaded');

  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await send(p, tap, 'QA tool check normal search', 'Synthetic reply');
  await openSteps(p, tap);
  await card(p).waitFor({ state: 'visible', timeout: 10000 });
  const h = await headerText(p);
  check(h.includes('Searching') && !h.includes('Not run'), `${tag} normal: a normal web search says nothing about not running (${h.replace(/\s+/g, ' ')})`);
  await card(p).scrollIntoViewIfNeeded();
  await shot(p, `web343-normal-done-${tag}`);
}

/** The real condition behind a fixed wait after a reply: the stub holds the chat's saved transcript with `needle` in an assistant entry
 *  (GET /api/chats/<id>/history, what a reload reads back). Polls every 50 ms for at most `timeoutMs` and then goes on either way, so a
 *  condition that never shows costs the wait but cannot fail a run by itself; a save that lands at once costs about nothing. */
async function savedTranscript(p, needle, { hash, timeoutMs = 15000 } = {}) {
  const at = hash ?? (await p.evaluate(() => window.location.hash));
  const id = (/^#\/chat\/([^/?]+)/.exec(at) || [])[1];
  const until = Date.now() + timeoutMs;
  while (id && Date.now() < until) {
    try {
      const r = await p.request.get(`${BASE}/api/chats/${encodeURIComponent(id)}/history`);
      const h = r.ok() ? (await r.json()).history : [];
      if (Array.isArray(h) && h.some((m) => m && m.role === 'assistant' && typeof m.content === 'string' && m.content.includes(needle))) return true;
    } catch {}
    await new Promise((r) => setTimeout(r, 50));
  }
  return false;
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_WEB_OFF_REFUSE: '1' }, stdio: 'ignore' });
        try {
          await waitUp();
          await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
          await runViewport(browser, opts);
        } catch (e) {
          fail(`${colorScheme}-${opts.viewport.width}: ${e.stack || e.message}`);
        } finally {
          server.kill();
          await new Promise((r) => server.once('exit', r));
        }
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
