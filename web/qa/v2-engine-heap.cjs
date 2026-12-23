#!/usr/bin/env node
// Opt-in long check (not part of the gate): live heap while the Engine page and the side animation panel stay open against a server whose
// /api/engine/devices answers 404 (QA_ENGINE_NODEVICES=1). Samples the JS heap after a forced collection every QA_HEAP_EVERY_S seconds
// (default 30) for QA_HEAP_MIN minutes in total (default 10, split between the two places); QA_HEAP_BUSY=1 runs the animated path (devices busy, numbers changing) instead of the 404 case and fails if the heap keeps climbing (last third above first third by more than 5 MB).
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
/** A phone opens the engine by the light in its bar; a computer by the shortcut (its button is in the Settings window). */
const openEngine = async (p) => { const light = p.locator('[data-engine-entry] button'); if (await light.count()) await light.first().click(); else await p.keyboard.press('Control+Shift+E'); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const SIZES = { wide: { viewport: { width: 1600, height: 900 } }, desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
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

async function open(browser, size, scheme, hash) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme });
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
const motion = (p, sel) => p.locator(`${sel} [data-silicon]`).first().getAttribute('data-silicon-motion');


const MIN = Number(process.env.QA_HEAP_MIN || 10);
// QA_HEAP_BUSY=1: the devices route answers busy with changing numbers (the animated path) instead of 404.
const BUSY = process.env.QA_HEAP_BUSY === '1';
const EVERY = Number(process.env.QA_HEAP_EVERY_S || 30) * 1000;
const mb = (n) => Math.round(n / 1048576 * 10) / 10;

async function measure(browser, name, hash) {
  const { ctx, p } = await open(browser, 'wide', 'light', '#/chat');
  let asked = 0;
  p.on('request', (r) => { if (new URL(r.url()).pathname === '/api/engine/devices') asked++; });
  await p.goto(`${BASE}/${hash}`);
  await p.waitForTimeout(3000);
  if (!hash.startsWith('#/engine')) {
    await openEngine(p);
  }
  if (BUSY) {
    const sel = hash.startsWith('#/engine') ? '[data-engine-animation] [data-silicon]' : '[data-engine-drawer] [data-silicon]';
    await p.locator(sel).first().waitFor({ state: 'visible', timeout: 45000 }).catch(async (e) => { console.log(`DEBUG ${name}: url ${p.url()}; has [data-engine-animation] ${await p.locator('[data-engine-animation]').count()}, [data-silicon] ${await p.locator('[data-silicon]').count()}, [data-engine-drawer] ${await p.locator('[data-engine-drawer]').count()}; text: ${(await p.locator('body').innerText()).replace(/\s+/g, ' ').slice(0, 300)}`); throw e; });
    check(await p.locator(sel).first().getAttribute('data-silicon-motion') === 'moving', `${name}: the drawing is moving while busy`);
  }
  const cdp = await ctx.newCDPSession(p);
  await cdp.send('Performance.enable');
  const samples = [];
  const end = Date.now() + (MIN / 2) * 60000;
  while (Date.now() < end) {
    await cdp.send('HeapProfiler.collectGarbage');
    const { metrics } = await cdp.send('Performance.getMetrics');
    samples.push(mb(metrics.find((m) => m.name === 'JSHeapUsedSize').value));
    await p.waitForTimeout(EVERY);
  }
  const third = Math.max(1, Math.floor(samples.length / 3));
  const avg = (a) => a.reduce((x, y) => x + y, 0) / a.length;
  const first = avg(samples.slice(0, third)); const last = avg(samples.slice(-third));
  console.log(`${name}: heap MB ${samples.join(', ')}; devices asked ${asked} time(s)`);
  check(last - first <= 5, `${name}: heap stays flat (first third ${first.toFixed(1)} MB, last third ${last.toFixed(1)} MB)`);
  if (!BUSY) check(asked <= 3, `${name}: a 404 devices route is not asked again and again (${asked})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    server = await startStub(BUSY ? { QA_ENGINE_VIEW: '1', QA_ENGINE_ACTIVITY: 'busy', QA_ENGINE_PLACEMENT: 'measured' } : { QA_ENGINE_VIEW: '1', QA_ENGINE_NODEVICES: '1' });
    await measure(browser, 'Engine page', '#/engine/live');
    await measure(browser, 'side panel (chat page)', '#/chat');
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); if (server) await stopStub(server); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
