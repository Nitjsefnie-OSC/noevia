#!/usr/bin/env node
// Browser check: the live engine animation panel in its two places (a side panel on a wide screen, and beside Engine Live), light and dark, desktop and phone,
// against the stub's synthetic readings. The side panel is hidden (not squeezed) on a narrow screen and on a phone, has a remembered switch, and is not drawn
// on the Engine page itself. The drawing moves only while a model is busy; the Brain tab does not exist because the stub has no Brain.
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

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    server = await startStub({ QA_ENGINE_VIEW: '1', QA_ENGINE_PLACEMENT: 'measured' });

    for (const scheme of ['light', 'dark']) {
      // Right-side Engine drawer opened by its shortcut.
      const { ctx, p, seen } = await open(browser, 'wide', scheme, '#/chat');
      await openEngine(p);
      await p.locator('[data-engine-drawer] [data-silicon]').waitFor({ state: 'visible', timeout: 30000 });
      const at = `wide ${scheme}`;
      check(await p.locator('[data-engine-drawer]').count() === 1, `${at}: the Engine drawer is open`);
      const m = await motion(p, '[data-engine-drawer]');
      check(m === 'moving' || m === 'still', `${at}: it draws (${m})`);
      // Facts tab was added in d309f9ad7; assert specifically that the Brain tab is absent.
      check(await p.locator('[data-anim-tab="brain"]').count() === 0, `${at}: no Brain tab (the server has no Brain)`);
      const words = await p.locator('[data-engine-drawer]').innerText();
      check(/Busy|Idle|Not measured/.test(words), `${at}: the state is in words ("${words.split('\n')[1] || ''}")`);
      check(await overflow(p) <= 0, `${at}: no sideways scroll`);
      await shot(p, `anim-side-${scheme}`);
      // Close hides the drawer, the shortcut opens it again.
      await p.locator('[data-engine-drawer-close]').click();
      await p.locator('[data-engine-drawer]').waitFor({ state: 'detached', timeout: 5000 }).catch(() => {});
      check(await p.locator('[data-engine-drawer]').count() === 0, `${at}: close hides the Engine drawer`);
      await openEngine(p);
      await p.locator('[data-engine-drawer] [data-silicon]').waitFor({ state: 'visible', timeout: 15000 });
      check(true, `${at}: the shortcut opens it again`);
      await p.locator('[data-engine-drawer-close]').click();
      // Not drawn twice on the Engine Live page.
      await p.goto(`${BASE}/#/engine/live`);
      await p.locator('[data-engine-live] [data-engine-animation] [data-silicon]').waitFor({ state: 'visible', timeout: 30000 });
      check(await p.locator('[data-engine-drawer]').count() === 0, `${at}: the drawer is closed on the Engine Live page`);
      check(await p.locator('[data-engine-animation]').count() === 1, `${at}: Engine Live shows the animation once, beside its readings`);
      await shot(p, `anim-engine-${scheme}`);
      check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await ctx.close();
    }

    // Narrow desktop and phone: no docked panel or waveform toggle; Engine drawer opens on demand and Engine Live still has it.
    for (const size of ['desktop', 'phone']) {
      const { ctx, p, seen } = await open(browser, size, 'dark', '#/chat');
      check(await p.locator('[data-live-panel]').count() === 0 && await p.locator('[data-live-panel-toggle]').count() === 0, `${size}: no docked side panel or sidebar waveform switch`);
      await openEngine(p);
      await p.locator('[data-engine-drawer] [data-silicon]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-engine-drawer-close]').click();
      check(await overflow(p) <= 0, `${size}: no sideways scroll on chat`);
      await p.goto(`${BASE}/#/engine/live`);
      await p.locator('[data-engine-animation] [data-silicon]').waitFor({ state: 'visible', timeout: 30000 });
      check(await overflow(p) <= 0, `${size}: no sideways scroll on Engine Live (${await overflow(p)})`);
      const box = await p.locator('[data-engine-animation] svg[data-silicon]').first().boundingBox();
      check(!!box && box.width > 150 && box.height > 100, `${size}: the drawing has a size (${box && Math.round(box.width)}x${box && Math.round(box.height)})`);
      await shot(p, `anim-engine-${size}-dark`);
      check(seen.errors.length === 0, `${size}: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await ctx.close();
    }
    // Reduced motion: still.
    {
      const ctx = await browser.newContext({ ...SIZES.wide, reducedMotion: 'reduce' });
      const p = await ctx.newPage();
      await p.goto(BASE + '/#/chat'); await p.waitForTimeout(600); await signIn(p);
      await p.goto(`${BASE}/#/engine/live`);
      await p.locator('[data-engine-animation] [data-silicon]').waitFor({ state: 'visible', timeout: 30000 });
      check(await motion(p, '[data-engine-animation]') === 'still', 'reduced motion: the drawing is a still frame');
      await ctx.close();
    }
    // Idle and unknown states.
    await stopStub(server);
    for (const [name, env, state] of [['idle', { QA_ENGINE_ACTIVITY: 'idle' }, 'idle'], ['no activity list', { QA_ENGINE_ACTIVITY: 'none' }, 'unknown']]) {
      server = await startStub({ QA_ENGINE_VIEW: '1', QA_ENGINE_PLACEMENT: 'measured', ...env });
      const { ctx, p } = await open(browser, 'wide', 'light', '#/engine/live');
      await p.locator('[data-engine-animation] [data-silicon]').waitFor({ state: 'visible', timeout: 30000 });
      check(await p.locator('[data-engine-animation] [data-silicon]').first().getAttribute('data-silicon') === state && await motion(p, '[data-engine-animation]') === 'still', `${name}: drawn as ${state}, still`);
      await shot(p, `anim-engine-${name.replace(/ /g, '-')}`);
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
  console.log(failed ? `${failed} check(s) failed` : 'v2 engine animation: all checks passed');
  process.exit(failed ? 1 : 0);
})();
