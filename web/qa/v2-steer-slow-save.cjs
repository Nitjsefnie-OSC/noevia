#!/usr/bin/env node
// noevia#4497: a kept reply is steered while the server needs 3 s to save what there is of it. In a real browser against the stub:
//   1. live: the reply streams, a steer stops it. The reply stops on screen at once, the steer goes out once the reply is saved, and after a
//      reload the chat holds the whole stopped reply between the two messages.
//   2. reload: the page reloads mid-reply first, so it has only the first words; the steer must not go out with those or without any.
//   3. limit: the save takes 9 s, longer than anyone waits. The steer says that it did not go out, its text stays in the box, and the reply shows
//      once it is saved.
//   npm run build && node qa/v2-steer-slow-save.cjs      (QA_STOP_ANSWER=old: the server as it was before #4497)
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const FIRST = 'A long synthetic reply about tide pools.';

let passed = 0;
let failed = 0;
const check = (ok, m) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
};
const qa = async (set) => (await fetch(`${BASE}/api/qa-detach`, set ? { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(set) } : {})).json();
const savedLength = async (id) => (await qa()).appends.find((a) => a.chatId === id);

async function waitUp() {
  for (let i = 0; i < 100; i += 1) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
}

const box = (p) => p.locator('textarea[aria-label="Message"]:visible');
/** The messages on screen, as [role, text]. */
const shown = (p) => p.evaluate(() => [...document.querySelectorAll('[data-role="user"], [data-role="assistant"]')].map((el) => [el.getAttribute('data-role'), el.innerText.replace(/\s+/g, ' ').trim()]));

async function startLongReply(p, text) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await box(p).waitFor({ state: 'visible', timeout: 15000 });
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) await radio.first().click();
  await box(p).fill(text);
  let sent = false;
  for (let i = 0; i < 3 && !sent; i += 1) {
    await p.locator('button[aria-label="Send"]:not([disabled]):visible').click();
    sent = await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ state: 'visible', timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error('the message was not sent');
  await p.locator('[data-role="assistant"]', { hasText: FIRST }).last().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  return decodeURIComponent(new URL(p.url()).hash.replace(/^#\/chat\//, ''));
}

/** Steers, waits for the steer to go out, and reads the chat again after a reload. */
async function steerAndReload(p, id, tag, text, meanwhile) {
  await box(p).fill(text);
  await box(p).press('Alt+Enter');
  await meanwhile?.();
  await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(4500); // the steered reply, and a slow save of the stopped one, are through
  const append = await savedLength(id);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(500);
  const after = await shown(p);
  await shot(p, `${tag}-after-reload`);
  const at = after.findIndex(([, words]) => words.includes(text));
  const stopped = after.slice(0, at).filter(([role]) => role === 'assistant').pop();
  check(append?.result === 'saved', `${tag}: the server's save of the stopped reply was taken (${JSON.stringify(append)})`);
  check(!!stopped && stopped[1].includes(FIRST), `${tag}: after a reload the stopped reply is still there (${stopped ? stopped[1].slice(0, 90) : 'gone'})`);
  return stopped ? stopped[1] : '';
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}: run npm run build first`); process.exit(1); }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_DETACH: 'kept', QA_STEER_QUEUE: '1' }, stdio: 'ignore' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await waitUp();
    const p = await (await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' })).newPage();
    p.on('pageerror', (e) => check(false, `page error: ${e.message}`));
    await p.goto(`${BASE}/ui-v2.html`);
    await signIn(p);
    await qa({ stopSaveMs: 3000, stopAnswer: process.env.QA_STOP_ANSWER === 'old' ? 'old' : 'new' });

    // 1. live
    const live = await startLongReply(p, 'QA longreply live');
    await steerAndReload(p, live, 'live', 'Steer the live reply', async () => {
      const last = async () => (await shown(p)).filter(([role]) => role === 'assistant').pop()[1];
      await p.waitForTimeout(700);
      const once = await last();
      await p.waitForTimeout(700);
      check(once === await last() && once.includes(FIRST), 'live: the reply stands still on screen while its save is waited for');
    });

    // 2. reload first
    const again = await startLongReply(p, 'QA longreply reload');
    await p.reload({ waitUntil: 'domcontentloaded' });
    await p.locator('[data-kept-running]').first().waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(3000); // the server writes on
    await steerAndReload(p, again, 'reload', 'Steer after the reload');

    // 3. past every limit
    await qa({ stopSaveMs: 9000 });
    const slow = await startLongReply(p, 'QA longreply limit');
    await box(p).fill('Steer over an open save');
    await box(p).press('Alt+Enter');
    const said = await p.getByText('Could not send your message now').first().waitFor({ state: 'visible', timeout: 8000 }).then(() => true, () => false);
    check(said, 'limit: the steer says that it did not go out');
    check((await box(p).inputValue()) === 'Steer over an open save', 'limit: its text stays in the box');
    await shot(p, 'limit-not-sent');
    await p.waitForTimeout(6500);
    const late = await savedLength(slow);
    check(late?.result === 'saved', `limit: the late save was taken (${JSON.stringify(late)})`);
    check(await p.locator('button[aria-label="Send"]:not([disabled]):visible').count() === 1, 'limit: the chat takes messages again once the reply is saved');
  } catch (e) {
    check(false, `run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close().catch(() => undefined);
    server.kill();
  }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
