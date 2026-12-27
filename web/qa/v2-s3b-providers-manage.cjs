#!/usr/bin/env node
// Playwright verification + screenshots for S3b AI Providers management (#272) at 1280 and 768 px.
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
    { id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [{ key: 'machineId', label: 'Machine', kind: 'text', required: false }], keyRequired: false },
    { id: 'cloud-gateway', label: 'Cloud account', icon: 'cloud', featured: true, defaultBaseUrl: 'https://api.example.test/v1', defaultPort: null, fields: [{ key: 'apiKey', label: 'API key', kind: 'secret', required: true }], keyRequired: true },
    { id: 'local-runner', label: 'Local runner', icon: 'server', featured: false, defaultBaseUrl: null, defaultPort: 11434, fields: [{ key: 'machineId', label: 'Machine', kind: 'text', required: false }], keyRequired: false },
  ],
};

const MACHINES = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', host: 'apphost', address: '127.0.0.1', services: [] },
    { id: 'modelhost', builtIn: false, engineHost: true, name: 'MODELHOST', host: '10.250.0.133', address: 'http://10.250.0.133:18000', roles: ['engine'], services: [] },
  ],
  services: [],
  health: { machines: { web: 'up', modelhost: 'up' } },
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

    let providers = [
      { id: 'prov-engine', label: 'Primary Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
      { id: 'prov-cloud', label: 'Team Cloud', baseUrl: 'https://api.example.test/v1', apiKeyMasked: 'sk-***8842', driver: 'cloud-gateway', machineId: 'web', enabled: true },
      { id: 'prov-not-approved', label: 'Member Endpoint', baseUrl: 'https://unapproved.example.test/v1', driver: 'cloud-gateway', machineId: 'web', enabled: true },
      { id: 'prov-invalid', label: 'Bad Address', baseUrl: 'not-a-valid-url', driver: 'local-runner', machineId: 'web', enabled: true },
      { id: 'prov-unauth', label: 'Keyed Endpoint', baseUrl: 'https://auth.example.test/v1', driver: 'cloud-gateway', machineId: 'web', enabled: true },
      { id: 'prov-off', label: 'Archive Endpoint', baseUrl: 'http://10.250.0.55:8000/v1', driver: 'local-runner', machineId: 'modelhost', enabled: false },
    ];
    let statuses = [
      { id: 'prov-engine', status: 'ready', checkedAt: Date.now() - 60_000, version: '5f60181', models: [{ id: 'chat-model-a', kind: 'chat' }] },
      { id: 'prov-cloud', status: 'ready', checkedAt: Date.now() - 60_000, models: [{ id: 'cloud-chat-1', kind: 'chat' }] },
      { id: 'prov-not-approved', status: 'warning', reason: 'not_approved', checkedAt: Date.now() - 60_000, models: [], error: 'Origin not on allowlist' },
      { id: 'prov-invalid', status: 'error', reason: 'invalid_url', checkedAt: Date.now() - 60_000, models: [], error: 'Malformed baseUrl' },
      { id: 'prov-unauth', status: 'error', reason: 'unauthenticated', checkedAt: Date.now() - 60_000, models: [], error: 'provider returned 401' },
      { id: 'prov-off', status: 'disabled', reason: 'disabled', checkedAt: Date.now() - 60_000, models: [] },
    ];

    await p.route('**/api/providers/*', (route) => {
      const req = route.request();
      if (req.method() === 'PUT') {
        const id = req.url().split('/').pop();
        const body = req.postDataJSON();
        providers = providers.map((x) => (x.id === id ? { ...x, enabled: body.enabled } : x));
        statuses = statuses.map((s) => (s.id === id ? { ...s, status: body.enabled ? 'ready' : 'disabled', reason: body.enabled ? undefined : 'disabled' } : s));
        return route.fulfill({ json: providers.find((x) => x.id === id) });
      }
      return route.fallback();
    });
    await p.route('**/api/features', (route) => route.fulfill({ json: { flags: { aiPane: true, aiProviders: true, engineView: true } } }));
    await p.route('**/api/providers/drivers', (route) => route.fulfill({ json: DRIVERS }));
    await p.route('**/api/providers/status', (route) => route.fulfill({ json: { providers: statuses } }));
    await p.route('**/api/models/machines', (route) => route.fulfill({ json: MACHINES }));
    await p.route('**/api/providers/discover', (route) => route.fulfill({
      json: [{ machineId: 'modelhost', address: 'http://10.250.0.133', port: 11434, driverGuess: 'local-runner', models: [{ id: 'local-chat', kind: 'chat' }, { id: 'local-embed', kind: 'embedding' }] }],
    }));
    await p.route('**/api/providers', (route) => {
      const req = route.request();
      if (req.method() === 'POST') {
        const body = req.postDataJSON();
        const created = { id: 'prov-added', label: body.label, baseUrl: body.baseUrl, driver: body.driver, machineId: body.machineId ?? 'modelhost', enabled: true };
        providers = [...providers, created];
        statuses = [...statuses, { id: 'prov-added', status: 'ready', checkedAt: Date.now(), models: [{ id: 'local-chat', kind: 'chat' }] }];
        return route.fulfill({ json: { ...created, machineId: null } });
      }
      return route.fulfill({ json: { providers } });
    });

    await p.goto(BASE + '/');
    await p.waitForTimeout(600);
    await signIn(p);

    await p.goto(BASE + '/#/ai');
    await p.waitForSelector('[data-provider-row="prov-engine"]', { timeout: 10000 });
    await p.waitForTimeout(300);

    // 1. Providers list with reasons (1280 & 768)
    // S3c device tabs: MODELHOST's rows first (the Off row runs there); the web host's rows under the Apphost tab.
    const ms02Text = await p.locator('.ai-providers-list').innerText();
    await p.locator('[data-device-tab="Apphost"]').click();
    await p.waitForSelector('[data-provider-row="prov-not-approved"]');
    const listText = await p.locator('.ai-providers-list').innerText();
    check(listText.includes('Not approved') && listText.includes('Invalid URL') && ms02Text.includes('Off'), 'list shows reason labels and Off');
    await shot(p, 's3b-providers-list-1280');
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(200);
    await shot(p, 's3b-providers-list-768');

    // 2. Detail with the switch (1280 & 768)
    await p.setViewportSize({ width: 1280, height: 800 });
    await p.locator('[data-provider-row="prov-cloud"]').click();
    await p.waitForSelector('[data-provider-toggle="prov-cloud"]');
    check((await p.locator('[data-provider-toggle="prov-cloud"]').getAttribute('aria-checked')) === 'true', 'detail switch is checked');
    await shot(p, 's3b-detail-switch-1280');
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(200);
    await shot(p, 's3b-detail-switch-768');

    // 3. Wizard driver picker (1280 & 768)
    await p.setViewportSize({ width: 1280, height: 800 });
    await p.locator('[data-add-provider-btn]').click();
    await p.waitForSelector('[data-driver-option="cloud-gateway"]');
    await p.locator('[data-wizard-show-more]').click();
    await p.waitForSelector('[data-driver-option="local-runner"]');
    pass('wizard shows featured and show-more drivers');
    await shot(p, 's3b-wizard-picker-1280');
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(200);
    await shot(p, 's3b-wizard-picker-768');

    // 4. Wizard form (1280 & 768)
    await p.setViewportSize({ width: 1280, height: 800 });
    await p.locator('[data-driver-option="cloud-gateway"]').click();
    await p.waitForSelector('[data-wizard-form]');
    check((await p.locator('[data-wizard-field="baseUrl"]').inputValue()) === 'https://api.example.test/v1', 'wizard form prefills defaultBaseUrl');
    await shot(p, 's3b-wizard-form-1280');
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(200);
    await shot(p, 's3b-wizard-form-768');

    // Close wizard
    await p.keyboard.press('Escape');
    await p.waitForTimeout(200);

    // 5. Discover results (1280 & 768)
    await p.setViewportSize({ width: 1280, height: 800 });
    await p.locator('[data-discover-btn]').click();
    await p.waitForSelector('[data-discover-item="0"]');
    const discText = await p.locator('[data-discover-item="0"]').innerText();
    check(discText.includes('MODELHOST') && discText.includes('11434') && discText.includes('2 models'), 'discover shows machine, port, and model count');
    await shot(p, 's3b-discover-results-1280');
    await p.setViewportSize({ width: 768, height: 900 });
    await p.waitForTimeout(200);
    await shot(p, 's3b-discover-results-768');

    console.log(failed ? `FAILED (${failed})` : 'ALL PASSED');
    process.exitCode = failed ? 1 : 0;
  } finally {
    if (browser) await browser.close().catch(() => {});
    server.kill('SIGTERM');
  }
})();
