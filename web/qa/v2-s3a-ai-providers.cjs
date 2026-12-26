#!/usr/bin/env node
// Playwright verification + screenshots for S3a AI Providers (#268) at 1280 and 768 px.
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

const DRIVERS = {
  drivers: [
    { id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false },
    { id: 'openai-compatible', label: 'OpenAI-compatible', icon: 'server', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
    { id: 'cloud-gateway', label: 'Cloud account', icon: 'cloud', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
  ],
};

const MACHINES = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', host: 'apphost', address: '127.0.0.1', services: ['reranker'] },
    { id: 'modelhost', builtIn: false, engineHost: true, name: 'MODELHOST', host: '10.250.0.133', address: 'http://10.250.0.133:18000', roles: ['engine'], services: ['chatFast', 'chatSmart'] },
  ],
  services: [],
  health: { machines: { web: 'up', modelhost: 'up' } },
};

const PROVIDERS = {
  providers: [
    { id: 'prov-engine', label: 'Primary Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost' },
    { id: 'prov-cloud', label: 'Team Cloud', baseUrl: 'https://api.example.test/v1', apiKeyMasked: 'sk-***8842', driver: 'cloud-gateway', machineId: 'web' },
    { id: 'prov-warn', label: 'Lab Endpoint', baseUrl: 'http://10.250.0.51:8000/v1', driver: 'openai-compatible', machineId: 'modelhost' },
    { id: 'prov-err', label: 'Local Studio', baseUrl: 'http://127.0.0.1:8888/v1', driver: 'openai-compatible', machineId: 'web' },
    { id: 'prov-off', label: 'Archive Endpoint', baseUrl: 'http://10.250.0.55:8000/v1', driver: 'openai-compatible', machineId: 'modelhost' },
  ],
};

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
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
    const p = await ctx.newPage();

    let statusCount = 0;
    let afterRefresh = false;
    await p.route('**/api/features', (route) => route.fulfill({ json: { flags: { aiPane: true, aiProviders: true, engineView: true } } }));
    await p.route('**/api/providers', (route) => route.fulfill({ json: PROVIDERS }));
    await p.route('**/api/providers/drivers', (route) => route.fulfill({ json: DRIVERS }));
    await p.route('**/api/providers/status', (route) => {
      statusCount += 1;
      const checkedAt = Date.now() - (afterRefresh ? 2_000 : 120_000);
      return route.fulfill({
        json: {
          providers: [
            {
              id: 'prov-engine',
              status: 'ready',
              checkedAt,
              version: '5f60181',
              models: [
                { id: 'chat-model-a', kind: 'chat' },
                { id: 'vision-model-b', kind: 'vision' },
                { id: 'dspark-chat-model-a', kind: 'drafter' },
                { id: 'embed-model-c', kind: 'embedding' },
              ],
            },
            { id: 'prov-cloud', status: 'ready', checkedAt, models: [{ id: 'cloud-chat-1', kind: 'chat' }] },
            { id: 'prov-warn', status: 'warning', checkedAt, models: [], error: 'Slow health check' },
            { id: 'prov-err', status: 'error', checkedAt, models: [], error: 'Endpoint not found' },
            { id: 'prov-off', status: 'disabled', checkedAt, models: [] },
          ],
        },
      });
    });
    await p.route('**/api/models/machines', (route) => route.fulfill({ json: MACHINES }));

    await p.goto(BASE + '/');
    await p.waitForTimeout(600);
    await signIn(p);

    await p.goto(BASE + '/#/ai');
    await p.waitForSelector('[data-provider-row="prov-engine"]', { timeout: 10000 });
    await p.waitForTimeout(300);

    const layout1280 = await p.evaluate(() => {
      const list = document.querySelector('.ai-providers-list')?.getBoundingClientRect();
      const detail = document.querySelector('[data-provider-detail]')?.getBoundingClientRect();
      return {
        listW: list ? Math.round(list.width) : 0,
        sideBySide: Boolean(list && detail && detail.left >= list.right - 2),
        overflow: document.documentElement.scrollWidth > window.innerWidth,
        machine: document.querySelector('[data-provider-machine]')?.textContent?.trim(),
        checked: document.querySelector('[data-providers-checked]')?.textContent?.trim(),
      };
    });
    check(layout1280.sideBySide && layout1280.listW >= 228 && layout1280.listW <= 236, `1280px side-by-side 14.5rem list (${layout1280.listW}px)`);
    check(!layout1280.overflow, '1280px no horizontal overflow');
    check(layout1280.machine === 'MODELHOST', `detail shows MODELHOST (${layout1280.machine})`);
    check(/Checked 2 minutes ago/.test(layout1280.checked || ''), `shows Checked 2 minutes ago (${layout1280.checked})`);
    await shot(p, 's3a-ai-providers-1280');

    // Refresh refetches status
    const beforeRefresh = statusCount;
    afterRefresh = true;
    await p.locator('button[aria-label="Refresh provider status"]').click();
    await p.waitForTimeout(300);
    check(statusCount > beforeRefresh, `refresh refetches /api/providers/status (${beforeRefresh} -> ${statusCount})`);

    // 768px viewport
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(300);
    const overflow768 = await p.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
    check(!overflow768, '768px no horizontal overflow');
    await shot(p, 's3a-ai-providers-768');

    console.log(failed ? `FAILED (${failed})` : 'ALL PASSED');
    process.exitCode = failed ? 1 : 0;
  } finally {
    if (browser) await browser.close().catch(() => {});
    server.kill('SIGTERM');
  }
})();
