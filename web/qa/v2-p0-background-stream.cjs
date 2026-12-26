#!/usr/bin/env node
// Playwright verification + screenshots for P0 background chat streaming against qa/v2-stub-server.cjs.
// Verifies:
//   1. Send a slow streaming prompt, navigate to another route (#/projects), wait for completion,
//      come back to the chat: the full reply is shown.
//   2. Send a slow streaming prompt, switch to another chat and back mid-stream: it re-attaches
//      live, keeps streaming, and finishes with the full reply.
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
const SLOW_REPLY = 'A slow synthetic reply that keeps going so Stop can be pressed while it streams word by word for a while yet';

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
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
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark', reducedMotion: 'reduce' });
    const p = await ctx.newPage();
    const errors = [];
    p.on('pageerror', (e) => errors.push(`pageerror ${e.message}`));
    p.on('console', (m) => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) errors.push(`console ${m.text()}`); });

    await p.goto(BASE + '/');
    await p.waitForSelector('#root *', { timeout: 15000 });
    await signIn(p);

    // 1. Send slow message, navigate to another route (#/projects), wait, come back: full reply shown.
    await p.locator('textarea[aria-label="Message"]').fill('slow background route test');
    await p.locator('button[aria-label="Send"]').click();
    await p.locator('button[aria-label="Stop generating"]').waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForFunction(() => document.body.innerText.includes('A slow synthetic'), null, { timeout: 5000 });
    const chatHash1 = await p.evaluate(() => window.location.hash);
    await shot(p, '01-route-streaming');

    await p.getByRole('button', { name: 'Projects' }).first().click();
    await p.waitForFunction(() => window.location.hash.startsWith('#/projects'), null, { timeout: 5000 });
    await p.getByRole('heading', { name: 'Projects' }).waitFor({ state: 'visible', timeout: 5000 });
    await shot(p, '02-away-on-projects');

    // Wait for the 22-word * 250ms stream (~5.5s) to finish and save in the background: until the stub holds the full reply.
    await savedTranscript(p, SLOW_REPLY, { hash: chatHash1 });
    await p.evaluate((h) => { window.location.hash = h; }, chatHash1);
    await p.waitForFunction((full) => document.body.innerText.includes(full), SLOW_REPLY, { timeout: 5000 });
    const stopAfterReturn1 = await p.locator('button[aria-label="Stop generating"]').count();
    const hasUserPrompt1 = await p.evaluate(() => [...document.querySelectorAll('[data-role="user"]')].some((n) => n.textContent?.includes('slow background route test')));
    check(stopAfterReturn1 === 0 && hasUserPrompt1 && (await p.evaluate((full) => document.body.innerText.includes(full), SLOW_REPLY)),
      'navigate away while streaming, wait, come back: full reply is shown');
    await shot(p, '03-route-returned-full');

    // 2. Send slow message, switch to another chat and back mid-stream: re-attaches live and completes.
    await p.getByRole('button', { name: 'New chat' }).first().click();
    await p.waitForFunction(() => (window.location.hash === '#/chat' || window.location.hash === '#/chat/') && !document.querySelector('[data-role="user"]'), null, { timeout: 5000 });
    await p.waitForTimeout(300);
    await p.locator('textarea[aria-label="Message"]').fill('slow switch reattach test');
    await p.locator('button[aria-label="Send"]').waitFor({ state: 'visible', timeout: 5000 });
    await p.locator('button[aria-label="Send"]').click();
    await p.locator('button[aria-label="Stop generating"]').waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForFunction(() => document.body.innerText.includes('A slow synthetic'), null, { timeout: 5000 });
    const chatHash2 = await p.evaluate(() => window.location.hash);

    // Switch to existing chat qa-c1 mid-stream.
    await p.getByRole('link', { name: /QA V2 KV offload notes/ }).first().click();
    await p.waitForFunction(() => document.body.innerText.includes('how should I offload KV'), null, { timeout: 5000 });
    const stopOnOtherChat = await p.locator('button[aria-label="Stop generating"]').count();
    check(stopOnOtherChat === 0, 'other chat shows its own history and is not marked streaming');
    await shot(p, '04-switched-to-other-chat');

    // Switch back mid-stream.
    await p.evaluate((h) => { window.location.hash = h; }, chatHash2);
    await p.waitForFunction((h) => window.location.hash === h && !!document.querySelector('[data-role="assistant"]'), chatHash2, { timeout: 5000 });
    await p.locator('button[aria-label="Stop generating"]').waitFor({ state: 'visible', timeout: 5000 });
    const stopReattached = await p.locator('button[aria-label="Stop generating"]').count();
    const hasPartial = await p.evaluate(() => document.querySelector('[data-role="assistant"]')?.textContent?.includes('A slow synthetic') ?? false);
    const hasUserPrompt2 = await p.evaluate(() => [...document.querySelectorAll('[data-role="user"]')].some((n) => n.textContent?.includes('slow switch reattach test')));
    check(stopReattached > 0 && hasPartial && hasUserPrompt2, 'switching back mid-stream re-attaches to live partial reply and streaming state');
    await shot(p, '05-reattached-mid-stream');

    await p.waitForFunction((full) => document.body.innerText.includes(full), SLOW_REPLY, { timeout: 10000 });
    await p.locator('button[aria-label="Stop generating"]').waitFor({ state: 'detached', timeout: 5000 });
    const hasUserPrompt2Final = await p.evaluate(() => [...document.querySelectorAll('[data-role="user"]')].some((n) => n.textContent?.includes('slow switch reattach test')));
    check(hasUserPrompt2Final && (await p.evaluate((full) => document.body.innerText.includes(full), SLOW_REPLY)),
      're-attached stream finishes and displays the full reply');
    await shot(p, '06-reattached-completed');

    check(errors.length === 0, `no page or console errors${errors.length ? `: ${errors.join(' | ')}` : ''}`);
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-p0-background-stream: all checks passed');
  process.exit(failed ? 1 : 0);
})();
