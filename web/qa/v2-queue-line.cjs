#!/usr/bin/env node
// Browser check: a chat turn that waits for the model says so in words (place and wait, then the model switch), the words go with the reply, and the small "AI busy: N
// waiting" pill shows in the top bar while turns wait; without the router's events and route nothing shows. Desktop and phone, light and dark, reduced motion, no sideways
// scroll. Against the stub with QA_QUEUE=1|status|noeta.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const SIZES = { desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  // QA_SHOTS_STDOUT=1 prints the main shots as base64 lines ("SHOT <name> <base64 png>") for a run whose files cannot be fetched afterwards.
  if (process.env.QA_SHOTS_STDOUT === '1' && /^queue-/.test(name)) {
    const buf = await p.screenshot({ fullPage: false });
    console.log(`SHOT ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env) {
  PORT = await freePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function open(browser, size, scheme, hash, extra = {}) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme, ...extra });
  const p = await ctx.newPage();
  const seen = { errors: [] };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  await p.goto(BASE + '/#/chat');
  await p.waitForTimeout(600);
  await signIn(p);
  if (hash !== '#/chat') await p.goto(BASE + '/' + hash);
  await p.waitForTimeout(800);
  return { ctx, p, seen };
}
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);



const send = async (p, text) => {
  await p.locator('textarea[aria-label="Message"]').fill(text);
  await p.locator('button[aria-label="Send"]').click();
};
const line = (p) => p.locator('[role="status"][data-queue]');
const pill = (p) => p.locator('[data-ai-busy]');
const waitText = (p, re, ms = 9000, any = false) => p.waitForFunction(([s, anyStatus]) => { const es = [...document.querySelectorAll(anyStatus ? '[role="status"]:not([data-ai-busy])' : '[role="status"][data-queue]')]; return es.some((e) => new RegExp(s).test(e.textContent || '')); }, [re.source, any], { timeout: ms }).then(() => true, () => false);

async function walk(browser, size, scheme) {
  const at = `${size} ${scheme}`;
  const { ctx, p, seen } = await open(browser, size, scheme, '#/chat');
  check(await pill(p).count() === 0, `${at}: no pill while nobody waits`);
  await send(p, 'hello');
  check(await waitText(p, /One chat is in line before yours\. About 40 s/), `${at}: place 2 with the wait is said`);
  await pill(p).first().waitFor({ state: 'visible', timeout: 8000 }).catch(() => undefined);
  // The slim desktop menu has room for the number only; the words are its name and hint. A phone's pill still writes them out.
  const named = await pill(p).first().getAttribute('aria-label').catch(() => '') || '';
  const shown = (await pill(p).first().innerText().catch(() => '')).trim();
  const n = (/^The AI is busy: (\d+) waiting/.exec(named) || [])[1];
  check(n !== undefined && (shown === n || shown === `AI busy: ${n} waiting`), `${at}: the pill says how many wait (${shown} / ${named})`);
  check(await line(p).getAttribute('data-queue') === 'queued', `${at}: marked as queued`);
  await shot(p, `queue-${size}-${scheme}-queued`);
  check(await waitText(p, /You're next\. About 18 s/), `${at}: the place moves to 1`);
  check(await waitText(p, /Switching model, about 8 s — #1 in line/), `${at}: the model switch is said`);
  check(await line(p).getAttribute('data-queue') === 'swapping', `${at}: marked as swapping`);
  await shot(p, `queue-${size}-${scheme}-swapping`);
  check(await overflow(p) <= 0, `${at}: no sideways scroll`);
  await line(p).waitFor({ state: 'detached', timeout: 12000 }).catch(() => undefined);
  check(await line(p).count() === 0, `${at}: the words are gone with the reply`);
  await p.waitForTimeout(4000);
  check(await pill(p).count() === 0, `${at}: the pill is gone when nobody waits`);
  check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function main() {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await withStub({ QA_QUEUE: '1' }, async () => {
      for (const size of ['desktop', 'phone']) for (const scheme of ['light', 'dark']) await walk(browser, size, scheme);
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/chat', { reducedMotion: 'reduce' });
      await send(p, 'hello');
      await line(p).first().waitFor({ state: 'visible', timeout: 9000 });
      const an = await line(p).first().evaluate((el) => getComputedStyle(el).animationName);
      check(an === 'none', `reduced motion: the waiting line does not pulse (${an})`);
      await ctx.close();
    });
    await withStub({ QA_QUEUE: 'status' }, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/chat');
      await send(p, 'hello');
      check(await waitText(p, /One chat is in line before yours\./, 9000, true), 'older status: worded with its place');
      check(await waitText(p, /Waited 12 s so far/, 1500, true), 'older status: the time already waited is said');
      await ctx.close();
    });
    await withStub({ QA_QUEUE: 'noeta' }, async () => {
      const { ctx, p } = await open(browser, 'phone', 'dark', '#/chat');
      await send(p, 'hello');
      check(await waitText(p, /^2 chats are in line before yours\.$/), 'no wait given: only the place, no invented wait');
      await ctx.close();
    });
    await withStub({}, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/chat');
      await send(p, 'hello');
      await p.waitForTimeout(3500);
      check(await line(p).count() === 0 && await pill(p).count() === 0, 'no router events or route: nothing shows, no error');
      await ctx.close();
    });
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
}

async function withStub(env, fn) {
  const server = await startStub({ QA_AI_PANE: '1', QA_ENGINE_VIEW: '1', ...env });
  try { await fn(); } finally { await stopStub(server); }
}
main();
