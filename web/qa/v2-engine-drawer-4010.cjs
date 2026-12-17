#!/usr/bin/env node
// Playwright verification + 6-viewport polish capture for #4010:
// Engine drawer (unified as "Models") wires VRAM, Context, and Model storage to existing measured
// read-only sources (/api/models/installed, /api/stats, /api/engine/devices) without triggering
// model loads, and keeps an honest "Not measured" fallback when genuinely unmeasured.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ALLOW_FAIL = process.env.QA_ALLOW_BEFORE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const freePort = () =>
  new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_ENGINE_VIEW: '1', QA_PER_CHAT_MODEL: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* waiting */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

const GIB = 1024 ** 3;

// Synthetic measured scenario (PB104/PB115):
// - /api/engine/devices reports GPU util + memTotalBytes (backfilled from cached host GPUs), memUsedBytes=null
// - /api/stats reports vramGb=14.5 from measured backend telemetry, tokensPerSecond=38.4, memoryGb=10.2
// - /api/models/installed reports loaded chat model with sizeGB=17.1 and maxContext=65536 (from /models status.args)
// In BEFORE mode, devices lacks memTotalBytes and models lacks sizeGB/maxContext (reproducing the PB115 screenshot).
function fixtures(beforeMode) {
  return {
    devices: {
      measuredAt: new Date().toISOString(),
      machines: [{
        machineId: 'engine',
        name: 'Engine host',
        kind: 'engine',
        source: 'agent',
        reason: null,
        windowMs: 1000,
        devices: [
          { id: 'gpu0', kind: 'gpu', name: null, memUsedBytes: null, memTotalBytes: beforeMode ? null : 16 * GIB, inference: true, utilPct: 48, tempC: 54, powerW: 92, clockMhz: 1850 },
          { id: 'gpu1', kind: 'gpu', name: null, memUsedBytes: null, memTotalBytes: beforeMode ? null : 16 * GIB, inference: true, utilPct: 36, tempC: 51, powerW: 78, clockMhz: 1720 },
          { id: 'cpu', kind: 'cpu', name: null, memUsedBytes: null, memTotalBytes: null, inference: false, utilPct: 18 },
          { id: 'ram', kind: 'ram', name: null, memUsedBytes: 24 * GIB, memTotalBytes: 64 * GIB, inference: false },
        ],
      }],
      activity: [{ model: 'Synthetic-27B', machineId: 'engine', state: 'busy', tokensPerSecond: 38.4 }],
    },
    stats: {
      up: true,
      telemetryScope: 'loaded model processes; counters reset on unload',
      mtp: [],
      tokensPerSecond: 38.4,
      timeToFirstToken: 0.4,
      inputTokens: null,
      outputTokens: null,
      inputTokensTotal: 2400,
      outputTokensTotal: 640,
      requestCount: 4,
      cpuPercent: 18,
      gpuPercent: 48,
      vramGb: beforeMode ? null : 14.5,
      memoryGb: 10.2,
    },
    models: [
      {
        name: 'Synthetic-27B',
        kind: 'chat',
        chatCapable: true,
        servable: true,
        labels: [],
        loaded: true,
        status: 'loaded',
        sizeGB: beforeMode ? null : 17.1,
        maxContext: beforeMode ? null : 65536,
      },
      {
        name: 'Synthetic-Flash',
        kind: 'chat',
        chatCapable: true,
        servable: true,
        labels: [],
        loaded: false,
        status: 'unloaded',
        sizeGB: beforeMode ? null : 9.4,
        maxContext: beforeMode ? null : 32768,
      },
    ],
  };
}

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-member');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

async function installRoutes(p, fix, loadPosts) {
  await p.route('**/api/engine/devices', async (route) => {
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(fix.devices) });
  });
  await p.route('**/api/stats', async (route) => {
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(fix.stats) });
  });
  await p.route('**/api/models/installed', async (route) => {
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(fix.models) });
  });
  await p.route('**/api/models/load', async (route) => {
    loadPosts.push(route.request().url());
    await route.fulfill({ status: 200, contentType: 'application/json', body: '{"ok":true}' });
  });
}

const VIEWPORTS = [
  { name: '1280x720-dark', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
  { name: '1280x720-light', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' } },
  { name: '1440x900-dark', opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' } },
  { name: '390x844-dark', opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '568x320-dark', opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '820x1180-touch-dark', opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
];

(async () => {
  const { child, base } = await startStub();
  const browser = await chromium.launch({ headless: true });
  try {
    const fix = fixtures(ALLOW_FAIL);
    for (const vp of VIEWPORTS) {
      const ctx = await browser.newContext(vp.opts);
      const p = await ctx.newPage();
      const errors = [];
      const loadPosts = [];
      p.on('pageerror', (err) => errors.push(err.message));
      await installRoutes(p, fix, loadPosts);
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
        await p.waitForTimeout(150);
      }
      const trigger = p.locator('[data-engine-entry] button').first();
      await trigger.waitFor({ state: 'visible', timeout: 15000 });
      await trigger.click();
      const drawer = p.locator('[data-engine-drawer]');
      await drawer.waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(350);
      await drawer.locator('[data-engine-drawer-metrics]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(150);

      const titleText = (await drawer.locator('[data-engine-drawer-title], .font-semibold').first().innerText()).trim();
      const vramText = (await drawer.locator('[data-metric="vram"]').innerText()).trim();
      const ctxText = (await drawer.locator('[data-metric="context"]').innerText()).trim();
      const storageText = (await drawer.locator('[data-metric="storage"]').innerText()).trim();
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

      console.log(`METRICS ${vp.name}: title="${titleText}" vram="${vramText}" context="${ctxText}" storage="${storageText}"`);
      check(/^Models$/i.test(titleText), `${vp.name}: drawer title unified as "Models" (got "${titleText}")`);
      check(/14\.5\s*GiB\s*\/\s*32(\.0)?\s*GiB/i.test(vramText), `${vp.name}: VRAM shows measured used / total ("${vramText}")`);
      check(/66K\s*max/i.test(ctxText), `${vp.name}: Context shows measured max ("${ctxText}")`);
      check(/17\.1\s*GB/i.test(storageText), `${vp.name}: Model storage shows measured loaded size ("${storageText}")`);
      check(loadPosts.length === 0, `${vp.name}: opening drawer triggers zero model loads`);
      check(overflow <= 1, `${vp.name}: overflow=${overflow}px`);
      check(errors.length === 0, `${vp.name}: zero page errors (${errors.join('; ')})`);
      await shot(p, `drawer-${vp.name}`);
      await ctx.close();
    }

    // Keyboard-open view (390x520)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 520 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const loadPosts = [];
      await installRoutes(p, fix, loadPosts);
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      await p.locator('[data-engine-entry] button').first().click();
      await p.locator('[data-engine-drawer]').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(300);
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 1, `keyboard-open-390x520: overflow=${overflow}px`);
      await shot(p, 'keyboard-open-390x520');
      await ctx.close();
    }

    // Honest total-only VRAM fallback (when memUsedBytes & stats.vramGb are null, but memTotalBytes is known)
    if (!ALLOW_FAIL) {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const loadPosts = [];
      const totalOnly = fixtures(false);
      totalOnly.stats.vramGb = null;
      await installRoutes(p, totalOnly, loadPosts);
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      await p.locator('[data-engine-entry] button').first().click();
      const drawer = p.locator('[data-engine-drawer]');
      await drawer.waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(300);
      const vramText = (await drawer.locator('[data-metric="vram"]').innerText()).trim();
      check(/Not measured/i.test(vramText) && /32(\.0)?\s*GiB/i.test(vramText), `total-only fallback: honest Not measured + 32 GiB total ("${vramText}")`);
      await shot(p, 'vram-total-only-1280x720-dark');
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  console.log(`DONE: failed=${failed}`);
  process.exit(ALLOW_FAIL ? 0 : (failed ? 1 : 0));
})();
