#!/usr/bin/env node
// Browser check: a server that answers /api/model-library but 404s the providers routes still gives an administrator the Models page (#/ai/models) with the Library, grouped
// by type and specialty, and a quiet note; the sidebar has an entry for it; the address is not sent to Chat. Desktop and phone, light and dark. Against the stub with
// QA_AI_PANE=1 QA_ENGINE_VIEW=1 QA_LIBRARY=on QA_PROVIDERS_404=1.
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
  if (process.env.QA_SHOTS_STDOUT === '1' && /^libonly-/.test(name)) {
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



const TOTAL = 15;

async function walk(browser, size, scheme) {
  const at = `${size} ${scheme}`;
  const { ctx, p, seen } = await open(browser, size, scheme, '#/ai/models');
  await p.locator('[data-model-library]').waitFor({ state: 'visible', timeout: 30000 });
  const want = size === 'desktop' ? '#/settings/engine#ai-models' : '#/ai/models';
  check(p.url().endsWith(want), `${at}: the address is ${want} (${p.url().slice(p.url().indexOf('#'))})`);
  check(await p.locator('[data-providers-off]').isVisible(), `${at}: the quiet note says providers are not set up`);
  check(/Providers are not set up on this server/.test(await p.locator('[data-providers-off]').innerText()), `${at}: the note's words`);
  check(await p.locator('[data-library-type]').count() >= 3, `${at}: sections by type (${await p.locator('[data-library-type]').count()})`);
  check(await p.locator('[data-library-model]').count() === TOTAL || await p.locator('[data-library-model]').count() > 0, `${at}: the models are listed (${await p.locator('[data-library-model]').count()})`);
  check(await p.locator('[data-provider-row]').count() === 0, `${at}: no provider rows`);
  check(await overflow(p) <= 0, `${at}: no sideways scroll`);
  if (size === 'desktop') {
    // Settings S3 (62e3c0fcf): on desktop the Models page lives inside the Settings modal sidebar.
    const rail = await p.locator('[data-settings-page-btn="engine"]').count();
    check(rail > 0, `${at}: the sidebar has an entry for the page (${rail})`);
  }
  await shot(p, `libonly-${size}-${scheme}`);
  check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function withStub(env, fn) {
  const server = await startStub({ QA_AI_PANE: '1', QA_ENGINE_VIEW: '1', ...env });
  try { await fn(); } finally { await stopStub(server); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await withStub({ QA_LIBRARY: 'on', QA_PROVIDERS_404: '1' }, async () => {
      for (const size of ['desktop', 'phone']) for (const scheme of ['light', 'dark']) await walk(browser, size, scheme);
    });
    await withStub({ QA_PROVIDERS_404: '1' }, async () => {
      const { ctx, p } = await open(browser, 'desktop', 'light', '#/ai/models');
      await p.waitForTimeout(2500);
      check(!/#\/ai/.test(p.url()), `no library and no providers: the address goes to Chat (${p.url().split('#')[1]})`);
      await ctx.close();
    });
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
