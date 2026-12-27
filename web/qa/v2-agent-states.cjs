#!/usr/bin/env node
// Synthetic agent states: opt-in stub, real client, no production requests or inference.
// npm run build && QA_SHOTS=<private-dir> node qa/v2-agent-states.cjs
'use strict';
const { steady } = require('./steady.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '../dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS;
const pass = (s) => console.log(`PASS: ${s}`);

async function run(browser, width, colorScheme, choice) {
  const boot = `const http = require('node:http'); const create = http.createServer;
    http.createServer = (...args) => { const s = create(...args); s.on('listening', () => console.log('PORT=' + s.address().port)); return s; };
    process.argv[2] = '0'; require(${JSON.stringify(path.join(__dirname, 'v2-stub-server.cjs'))});`;
  const server = spawn(process.execPath, ['-e', boot], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
  let ctx;
  try {
    const port = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('stub readiness timeout')), 10000);
      let output = '';
      server.stdout.on('data', (chunk) => { output += chunk; const m = /PORT=(\d+)/.exec(output); if (m) { clearTimeout(timer); resolve(Number(m[1])); } });
      server.once('error', (e) => { clearTimeout(timer); reject(e); });
      server.once('exit', () => { clearTimeout(timer); reject(new Error('stub exited')); });
    });
    const base = `http://127.0.0.1:${port}`;
    ctx = await browser.newContext({ viewport: { width, height: 844 }, colorScheme, reducedMotion: 'reduce', ...(width < 600 ? { isMobile: true, hasTouch: true } : {}) });
    const errors = [];
    const page = await ctx.newPage();
    page.on('pageerror', (e) => errors.push(e.message));
    const auth = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    assert.equal(auth.status(), 200);
    await page.goto(`${base}/ui-v2.html#/agents`);
    const pending = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Pelican pending', exact: true }) });
    await pending.getByRole('button', { name: 'Approve', exact: true }).waitFor();
    const denied = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Pelican denied', exact: true }) });
    const expired = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Pelican expired', exact: true }) });
    assert.match(await denied.innerText(), /Denied|Rejected/);
    assert.match(await expired.innerText(), /Expired/);
    assert.equal(await denied.getByRole('button', { name: 'Approve', exact: true }).count(), 0);
    assert.equal(await expired.getByRole('button', { name: 'Approve', exact: true }).count(), 0);
    const tag = `${width}-${colorScheme}-${choice}`;
    const shot = async (state) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await page.screenshot({ path: path.join(SHOTS, `agents-${tag}-${state}.png`), fullPage: false }); } };
    await pending.scrollIntoViewIfNeeded();
    await shot('pending');
    const button = pending.getByRole('button', { name: choice === 'approve' ? 'Approve' : 'Deny', exact: true });
    await steady(button);
    await button.focus();
    assert.equal(await button.evaluate((el) => el === document.activeElement), true);
    await button.press('Enter');
    await pending.getByText(choice === 'approve' ? 'Approved' : 'Rejected', { exact: true }).waitFor();
    await shot('resolved');
    await page.reload();
    await pending.getByText(choice === 'approve' ? 'Approved' : 'Rejected', { exact: true }).waitFor();
    assert.equal(await pending.getByRole('button', { name: 'Approve', exact: true }).count(), 0);
    const detail = await (await ctx.request.get(`${base}/api/agents/runs/qa-pelican-ongoing`)).json();
    assert.equal(detail.state, 'running');
    assert.deepEqual(detail.steps.map((s) => s.state), ['done', 'done', 'running']);
    const summary = await (await ctx.request.get(`${base}/api/agents/summary`)).json();
    assert.equal(summary.needsYou, 0);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    assert.deepEqual(errors, []);
    pass(`${tag}: pending, denied, expired, keyboard decision, persisted result, ongoing steps API, no overflow`);
    // The same client must not expose the fixture to the QA member.
    await ctx.request.post(`${base}/api/auth/logout`, { data: {} });
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-member', password: 'qa-v2-password' } });
    await page.reload();
    // L38: the link stays and the page says Agents is not switched on, with none of the other account's runs on it.
    await page.locator('[data-agents-off]').waitFor();
    assert.equal(await page.getByText(/Pelican/).count(), 0);
    assert.equal((await ctx.request.get(`${base}/api/agents/summary`)).status(), 404);
    pass(`${tag}: member deep link denied`);
  } finally {
    if (ctx) await ctx.close();
    if (server.exitCode === null && server.signalCode === null) { const ended = once(server, 'exit'); server.kill(); await ended; }
  }
}

(async () => {
  assert.ok(fs.existsSync(path.join(DIST, 'ui-v2.html')), 'build the web client before browser QA');
  const browser = await chromium.launch({ ...(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {}) });
  try {
    for (const width of [1280, 390]) for (const theme of ['light', 'dark']) await run(browser, width, theme, theme === 'light' ? 'approve' : 'reject');
  } finally { await browser.close(); }
})().catch((e) => { console.error(`FAIL: ${e.stack || e}`); process.exitCode = 1; });
