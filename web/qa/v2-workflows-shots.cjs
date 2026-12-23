#!/usr/bin/env node
// Synthetic Workflows screenshots (stub server, no production requests).
// npm run build && QA_SHOTS=<dir> QA_CHROME_PATH=<chrome> PLAYWRIGHT_MODULE=<playwright> node qa/v2-workflows-shots.cjs
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '../dist'));
const SHOTS = process.env.QA_SHOTS || path.join(__dirname, '../qa-shots');

async function main() {
  const boot = `const http = require('node:http'); const create = http.createServer;
    http.createServer = (...args) => { const s = create(...args); s.on('listening', () => console.log('PORT=' + s.address().port)); return s; };
    process.argv[2] = '0'; require(${JSON.stringify(path.join(__dirname, 'v2-stub-server.cjs'))});`;
  const server = spawn(process.execPath, ['-e', boot], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'n8n' }, stdio: ['ignore', 'pipe', 'inherit'] });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    const port = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('stub readiness timeout')), 10000);
      let out = '';
      server.stdout.on('data', (c) => { out += c; const m = /PORT=(\d+)/.exec(out); if (m) { clearTimeout(timer); resolve(Number(m[1])); } });
      server.once('exit', () => { clearTimeout(timer); reject(new Error('stub exited')); });
    });
    const base = `http://127.0.0.1:${port}`;
    fs.mkdirSync(SHOTS, { recursive: true });
    for (const [width, height] of [[1440, 900], [390, 844]]) {
      for (const mode of ['ok', 'key_missing']) {
        const ctx = await browser.newContext({ viewport: { width, height }, colorScheme: 'dark', reducedMotion: 'reduce', ...(width < 600 ? { isMobile: true, hasTouch: true } : {}) });
        const errors = [];
        const page = await ctx.newPage();
        page.on('pageerror', (e) => errors.push(e.message));
        assert.equal((await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } })).status(), 200);
        await ctx.request.post(`${base}/api/qa-workflows`, { data: { mode } });
        await ctx.request.post(`${base}/api/qa-workspaces`, { data: { up: ['n8n'] } });
        await page.goto(`${base}/ui-v2.html#/agents/workflows`);
        await page.locator(mode === 'ok' ? '[data-workflows-list]' : '[data-workflows-key-missing]').waitFor();
        await page.waitForTimeout(400);
        await page.screenshot({ path: path.join(SHOTS, `workflows-${width}-dark-${mode}.png`), fullPage: false });
        if (mode === 'ok') {
          const more = page.locator('[data-rail-more]').first();
          if (width >= 600) {
            if (await more.count()) await more.click();
          } else {
            await page.getByRole('button', { name: /open history|menu/i }).first().click().catch(() => {});
            await page.waitForTimeout(300);
            const m = page.locator('[data-rail-more]').first();
            if (await m.count()) await m.click();
          }
          await page.waitForTimeout(300);
          const row = width >= 600 ? page.locator('[data-agent-rail]').getByText('Workflows', { exact: true }) : page.locator('[data-rail-list="agents"]').getByText('Workflows', { exact: true });
          await row.first().waitFor({ timeout: 8000 });
          assert.ok(await row.first().isVisible(), 'Workflows rail/tab entry visible');
          console.log(`rail workflows entry visible (${width})`);
          await page.screenshot({ path: path.join(SHOTS, `workflows-rail-${width}-dark.png`) });
        }
        assert.deepEqual(errors, []);
        console.log(`PASS: workflows ${width} dark ${mode}`);
        await ctx.close();
      }
    }
  } finally { await browser.close(); server.kill(); }
}
main().catch((e) => { console.error(e); process.exit(1); });
