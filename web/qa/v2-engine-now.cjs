#!/usr/bin/env node
// Browser check: Engine > Live "Right now" on desktop and phone, light and dark, against the stub's synthetic readings.
// A busy model moves (a real CSS animation), an idle, unknown or unreported one does not; reduced motion is still; a hidden tab asks nothing.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = 0;
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;
// The runner hands every script a port, but another script (or an old stub) may still answer there; this one takes a port nothing answers on, so it never reads another stub.
const SIZES = { desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env) {
  PORT = takePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_ENGINE_VIEW: '1', QA_ENGINE_PLACEMENT: 'measured', ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(p) {
  await p.locator('[data-engine-live], input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 45000 });
  if (await p.locator('[data-engine-live]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function openLive(browser, size, scheme, extra = {}) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme, ...extra });
  const p = await ctx.newPage();
  const seen = { errors: [], reads: 0 };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  p.on('request', (r) => { if (new URL(r.url()).pathname === '/api/engine/devices') seen.reads++; });
  seen.log = [];
  p.on('response', (r) => { const u = new URL(r.url()).pathname; if (/\/api\/(engine\/|models\/machines)/.test(u) && !u.endsWith('devices')) seen.log.push(`${u.split('/').pop()} ${r.status()}`); });
  await p.goto(BASE + '/#/engine/live');
  await p.waitForTimeout(600);
  await signIn(p);
  if (!(await p.locator('[data-engine-live]').count())) await p.goto(BASE + '/#/engine/live');
  await p.locator('[data-engine-now]').waitFor({ state: 'visible', timeout: 45000 });
  // The first answer is in once the panel shows rows or says why it has none.
  await p.locator('[data-engine-now] [data-activity], [data-engine-now] [data-now-note]:not([data-now-note="reading"])').first().waitFor({ state: 'visible', timeout: 45000 });
  await p.waitForTimeout(500);
  return { ctx, p, seen };
}

/** Where the first running dot is, and what animates it. */
const dot = (p) => p.evaluate(() => {
  const el = document.querySelector('[data-engine-flow="moving"] > span');
  return el ? { name: getComputedStyle(el).animationName, x: Math.round(el.firstElementChild.getBoundingClientRect().x) } : null;
});
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });

    server = await startStub({});
    for (const size of ['desktop', 'phone']) {
      for (const scheme of ['light', 'dark']) {
        const at = `${size} ${scheme}`;
        const { ctx, p, seen } = await openLive(browser, size, scheme);
        const words = await p.locator('[data-engine-now]').innerText();
        check(/Busy · speed shows when a reply finishes/.test(words) && /Idle · just finished at \d+[.,]\d tok\/s/.test(words), `${at}: the busy model reads "Busy" and a finished reply gives its speed`);
        const a = await dot(p); await p.waitForTimeout(330); const b = await dot(p);
        check(!!a && a.name === 'engine-flow' && !!b && a.x !== b.x, `${at}: the flow really moves (${a && a.name}, x ${a && a.x} -> ${b && b.x})`);
        await p.locator('[data-device][data-working] [data-held="Synthetic-27B"]').first().waitFor({ timeout: 30000 }).catch(() => {});
        const marked = await p.locator('[data-device][data-working] [data-held="Synthetic-27B"]').count() > 0;
        const why = marked ? '' : ` [on the page: ${await p.evaluate(() => [...document.querySelectorAll('[data-machine]')].map((c) => `${c.dataset.machine}=${[...c.querySelectorAll('[data-device]')].map((d) => d.dataset.device + (d.dataset.working ? '*' : '') + ':' + d.querySelectorAll('[data-held]').length).join(',') || 'no devices'}`).join(' ; '))}; asked: ${seen.log.join(', ')}]`;
        check(marked, `${at}: the devices holding the model are marked working and name it${why}`);
        check(await p.locator('[data-busy-bar]').count() > 0, `${at}: a measured busy figure has its bar`);
        check(await overflow(p) <= 0, `${at}: no sideways scroll`);
        await shot(p, `engine-now-${size}-${scheme}`);
        if (SHOTS) {
          await p.locator('[data-working]').first().scrollIntoViewIfNeeded();
          await shot(p, `engine-now-devices-${size}-${scheme}`);
        }
        check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join(' | ') || 'none'})`);
        await ctx.close();
      }
    }

    {
      const { ctx, p, seen } = await openLive(browser, 'desktop', 'light');
      let before = seen.reads;
      await p.waitForTimeout(6000);
      const rate = seen.reads - before;
      check(rate >= 2 && rate <= 4, `a visible tab reads the devices about every 2 s (${rate} reads in 6 s)`);
      await p.evaluate(() => { Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' }); document.dispatchEvent(new Event('visibilitychange')); });
      await p.waitForTimeout(500);
      before = seen.reads;
      await p.waitForTimeout(6000);
      check(seen.reads === before, `a hidden tab reads nothing (${seen.reads - before} reads in 6 s)`);
      await p.evaluate(() => { Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' }); document.dispatchEvent(new Event('visibilitychange')); });
      await p.waitForTimeout(1000);
      check(seen.reads > before, 'coming back reads at once');
      await ctx.close();
    }

    {
      const { ctx, p } = await openLive(browser, 'phone', 'light', { reducedMotion: 'reduce' });
      check(await p.locator('[data-engine-flow="moving"]').count() === 0 && await p.locator('[data-engine-flow="still"]').count() > 0, 'reduced motion: still bars, nothing moving');
      check(/Busy/.test(await p.locator('[data-engine-now]').innerText()), 'reduced motion: the same words');
      await shot(p, 'engine-now-reduced-motion-phone-light');
      await ctx.close();
    }
    await stopStub(server);

    // The server's real answer (noevia#3618): machine "engine", no placement route, one model each busy, idle and unknown, a GPU driver it cannot read.
    server = await startStub({ QA_ENGINE_BACKEND: '1', QA_ENGINE_PLACEMENT: 'off' });
    for (const size of ['desktop', 'phone']) {
      for (const scheme of ['light', 'dark']) {
        const at = `server shape ${size} ${scheme}`;
        const { ctx, p, seen } = await openLive(browser, size, scheme);
        check(await p.locator('[data-activity="busy"] [data-engine-flow="moving"]').count() === 1, `${at}: only the busy model moves`);
        check(await p.locator('[data-activity="idle"] [data-engine-flow]').count() === 0 && await p.locator('[data-activity="unknown"] [data-engine-flow]').count() === 0, `${at}: idle and unknown are still`);
        check((await p.locator('[data-activity="unknown"] [data-unknown]').innerText()) === '?', `${at}: unknown shows a "?"`);
        await p.locator('[data-machine] [data-device="gpu0"] [data-busy-bar]').waitFor({ timeout: 30000 }).catch(() => {});
        check(await p.locator('[data-machine] [data-device="gpu0"] [data-busy-bar]').count() === 1, `${at}: machine "engine" fills the engine card`);
        check(await p.locator('[data-unsupported-driver]').count() === 1, `${at}: the unreadable driver is said`);
        check(await overflow(p) <= 0, `${at}: no sideways scroll`);
        await shot(p, `server-shape-${size}-${scheme}`);
        if (SHOTS) {
          await p.locator('[data-unsupported-driver]').scrollIntoViewIfNeeded();
          await shot(p, `server-shape-devices-${size}-${scheme}`);
        }
        check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join(' | ') || 'none'})`);
        await ctx.close();
      }
    }
    {
      const { ctx, p } = await openLive(browser, 'phone', 'light', { reducedMotion: 'reduce' });
      check(await p.locator('[data-engine-flow="moving"]').count() === 0 && await p.locator('[data-activity="busy"] [data-engine-flow="still"]').count() === 1, 'server shape reduced motion: the busy bar is still');
      await ctx.close();
    }
    await stopStub(server);

    for (const [name, env, note] of [
      ['idle', { QA_ENGINE_ACTIVITY: 'idle' }, null],
      ['no activity list', { QA_ENGINE_ACTIVITY: 'none' }, 'no-activity'],
      ['no readings route', { QA_ENGINE_NODEVICES: '1' }, 'unavailable'],
    ]) {
      server = await startStub(env);
      const { ctx, p, seen } = await openLive(browser, 'phone', 'dark');
      check(await p.locator('[data-engine-flow]').count() === 0, `${name}: nothing moves`);
      if (note) check(await p.locator(`[data-now-note="${note}"]`).count() === 1, `${name}: it says so ("${(await p.locator(`[data-now-note="${note}"]`).innerText().catch(() => ''))}")`);
      check(seen.errors.length === 0, `${name}: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await shot(p, `engine-now-${name.replace(/ /g, '-')}-phone-dark`);
      await ctx.close();
      await stopStub(server);
    }
    server = null;
  } catch (e) {
    check(false, `playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    if (server) server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2 engine now: all checks passed');
  process.exit(failed ? 1 : 0);
})();
