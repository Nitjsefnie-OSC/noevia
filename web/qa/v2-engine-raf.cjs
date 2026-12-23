#!/usr/bin/env node
// Browser check: animation frames per second (rAF callbacks) while the drawing is busy and visible, and after the tab is hidden (the app must pause its loop),
// for the side panel and the Engine page. The hidden state is emulated by the page's own visibilityState (what the app reads) plus a visibilitychange event.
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



const WINDOW_MS = Number(process.env.QA_RAF_MS || 8000);

async function fps(p) {
  await p.evaluate(() => { window.__raf = 0; });
  await p.waitForTimeout(WINDOW_MS);
  const n = await p.evaluate(() => window.__raf);
  return n / (WINDOW_MS / 1000);
}
async function setVisible(p, visible) {
  await p.evaluate((v) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (v ? 'visible' : 'hidden') });
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => !v });
    document.dispatchEvent(new Event('visibilitychange'));
  }, visible);
}
async function measure(browser, name, hash) {
  const { ctx, p } = await open(browser, 'wide', 'light', '#/chat');
  await p.goto(`${BASE}/${hash}`);
  if (!hash.startsWith('#/engine')) {
    await openEngine(p);
  }
  const sel = hash.startsWith('#/engine') ? '[data-engine-animation] [data-silicon]' : '[data-engine-drawer] [data-silicon]';
  await p.locator(sel).first().waitFor({ state: 'visible', timeout: 45000 }).catch(async (e) => { console.log(`DEBUG ${name}: url ${p.url()}; has [data-engine-animation] ${await p.locator('[data-engine-animation]').count()}, [data-silicon] ${await p.locator('[data-silicon]').count()}, [data-engine-drawer] ${await p.locator('[data-engine-drawer]').count()}; text: ${(await p.locator('body').innerText()).replace(/\s+/g, ' ').slice(0, 300)}`); throw e; });
  // Count every frame callback from here on (the app asks for the next frame through the global each time, so patching after load is seen).
  await p.evaluate(() => { const orig = window.requestAnimationFrame.bind(window); window.__raf = 0; window.requestAnimationFrame = (cb) => orig((t) => { window.__raf++; cb(t); }); });
  await p.waitForTimeout(2000);
  const shown = await fps(p);
  await setVisible(p, false);
  await p.waitForTimeout(1500);
  const hidden = await fps(p);
  await setVisible(p, true);
  await p.waitForTimeout(1500);
  const back = await fps(p);
  console.log(`${name}: rAF per second: visible ${shown.toFixed(1)}, hidden ${hidden.toFixed(1)}, visible again ${back.toFixed(1)}`);
  check(shown > 5, `${name}: it draws while busy and visible (${shown.toFixed(1)} fps)`);
  check(hidden <= 1, `${name}: it stops asking for frames while hidden (${hidden.toFixed(1)} fps)`);
  check(back > 5, `${name}: it draws again when the tab is back (${back.toFixed(1)} fps)`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    server = await startStub({ QA_ENGINE_VIEW: '1', QA_ENGINE_ACTIVITY: 'busy', QA_ENGINE_PLACEMENT: 'measured' });
    await measure(browser, 'Engine page', '#/engine/live');
    await measure(browser, 'side panel (chat page)', '#/chat');
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); if (server) await stopStub(server); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
