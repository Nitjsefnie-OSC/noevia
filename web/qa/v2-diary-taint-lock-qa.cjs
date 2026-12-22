#!/usr/bin/env node
// Synthetic Playwright QA for Settings > Service tokens > Diary read lock (per-token + whole-account).
// Zero live data, zero external requests. Saves screenshots to QA_SHOTS (default reports/diary-taint-per-token/round-1).
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '../dist'));
const SHOTS = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '../../reports/diary-taint-per-token/round-1'));
const HOUR = 3600000;
const TOK_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const TOK_LONG = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const TOK_REV = 'cccccccccccccccccccccccccccccccc';
const TOK_HELPER = 'dddddddddddddddddddddddddddddddd';

function makeTokens() {
  const now = Date.now();
  return [
    {
      id: TOK_A,
      label: 'diary-bridge-consumer',
      scopes: ['inference:local'],
      ownerClass: false,
      createdAt: now - 48 * HOUR,
      lastUsedAt: now - 2 * HOUR,
      expiresAt: now + 88 * 24 * HOUR,
      never: false,
    },
    {
      id: TOK_HELPER,
      label: 'everyday-automation-helper',
      scopes: ['chat', 'agent'],
      ownerClass: false,
      createdAt: now - 10 * 24 * HOUR,
      lastUsedAt: now - 10 * 60 * 1000,
      expiresAt: now + 80 * 24 * HOUR,
      never: false,
    },
    {
      id: TOK_LONG,
      label: 'averylongsyntheticconsumerlabel123'.slice(0, 32),
      scopes: ['inference:local'],
      ownerClass: false,
      createdAt: now - 20 * HOUR,
      lastUsedAt: now - 25 * HOUR,
      expiresAt: now + 60 * 24 * HOUR,
      never: false,
    },
  ];
}

function statePayload(name) {
  const now = Date.now();
  const base = {
    enabled: true,
    surfaceBEnabled: true,
    activeGrants: [],
    taintMinClearHours: 24,
    taintedLineageCount: 0,
  };
  switch (name) {
    case 'clean':
      return { ...base, diaryTainted: false, accountTainted: false, taintStoreCorrupt: false, taintScopeMode: 'token', taintedTokens: [] };
    case 'cooldown':
      return {
        ...base,
        diaryTainted: true,
        accountTainted: false,
        taintStoreCorrupt: false,
        taintScopeMode: 'token',
        taintLastReadAtMs: now - 2 * HOUR,
        taintMinClearAtMs: now + 22 * HOUR,
        lastTokenId: TOK_A,
        taintedLineageCount: 1,
        taintedTokens: [
          {
            tokenId: TOK_A,
            label: 'diary-bridge-consumer',
            tokenPresent: true,
            tainted: true,
            firstTaintedAtMs: now - 2 * HOUR,
            lastReadAtMs: now - 2 * HOUR,
            minClearAtMs: now + 22 * HOUR,
            readCount: 3,
            canClearNow: false,
            hasActiveGrant: false,
          },
        ],
      };
    case 'ready':
      return {
        ...base,
        diaryTainted: true,
        accountTainted: false,
        taintStoreCorrupt: false,
        taintScopeMode: 'token',
        taintLastReadAtMs: now - 25 * HOUR,
        taintMinClearAtMs: now - HOUR,
        lastTokenId: TOK_LONG,
        taintedLineageCount: 2,
        taintedTokens: [
          {
            tokenId: TOK_LONG,
            label: 'averylongsyntheticconsumerlabel123'.slice(0, 32),
            tokenPresent: true,
            tainted: true,
            firstTaintedAtMs: now - 25 * HOUR,
            lastReadAtMs: now - 25 * HOUR,
            minClearAtMs: now - HOUR,
            readCount: 5,
            canClearNow: true,
            hasActiveGrant: false,
          },
        ],
      };
    case 'account':
      return {
        ...base,
        diaryTainted: true,
        accountTainted: true,
        taintStoreCorrupt: false,
        taintScopeMode: 'account',
        persistentGrantEnabled: true,
        taintLastReadAtMs: now - 26 * HOUR,
        taintMinClearAtMs: now - 2 * HOUR,
        lastTokenId: TOK_A,
        taintedTokens: [],
      };
    case 'corrupt':
      return {
        ...base,
        diaryTainted: true,
        accountTainted: true,
        taintStoreCorrupt: true,
        taintScopeMode: 'token',
        taintedTokens: [],
      };
    case 'revoked':
      return {
        ...base,
        diaryTainted: true,
        accountTainted: false,
        taintStoreCorrupt: false,
        taintScopeMode: 'token',
        taintLastReadAtMs: now - 3 * HOUR,
        taintMinClearAtMs: now + 21 * HOUR,
        lastTokenId: TOK_REV,
        taintedTokens: [
          {
            tokenId: TOK_REV,
            label: 'retired-diary-consumer',
            tokenPresent: false,
            tainted: true,
            firstTaintedAtMs: now - 3 * HOUR,
            lastReadAtMs: now - 3 * HOUR,
            minClearAtMs: now + 21 * HOUR,
            readCount: 1,
            canClearNow: false,
            hasActiveGrant: false,
          },
        ],
      };
    default:
      throw new Error(`unknown state: ${name}`);
  }
}

async function startStub() {
  const boot = `const http = require('node:http'); const create = http.createServer;
    http.createServer = (...args) => { const s = create(...args); s.on('listening', () => console.log('PORT=' + s.address().port)); return s; };
    process.argv[2] = '0'; require(${JSON.stringify(path.join(__dirname, 'v2-stub-server.cjs'))});`;
  const server = spawn(process.execPath, ['-e', boot], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('stub timeout')), 10000);
    let out = '';
    server.stdout.on('data', (c) => {
      out += c;
      const m = /PORT=(\d+)/.exec(out);
      if (m) { clearTimeout(timer); resolve(Number(m[1])); }
    });
    server.once('exit', () => { clearTimeout(timer); reject(new Error('stub exited')); });
  });
  return { server, base: `http://127.0.0.1:${port}` };
}

async function run() {
  assert.ok(fs.existsSync(path.join(DIST, 'ui-v2.html')), 'build web/dist first');
  fs.mkdirSync(SHOTS, { recursive: true });
  const { server, base } = await startStub();
  const browser = await chromium.launch({
    ...(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {}),
  });
  const results = [];
  try {
    const states = ['clean', 'cooldown', 'ready', 'account', 'corrupt', 'revoked'];
    for (const [width, height, colorScheme] of [
      [1280, 800, 'dark'],
      [1280, 800, 'light'],
      [360, 800, 'dark'],
      [360, 800, 'light'],
    ]) {
      for (const st of states) {
        if (width === 360 && colorScheme === 'dark' && !['cooldown', 'ready', 'corrupt'].includes(st)) continue;
        if (width === 360 && colorScheme === 'light' && !['cooldown'].includes(st)) continue;
        if (width === 1280 && colorScheme === 'light' && !['cooldown', 'ready', 'account', 'corrupt'].includes(st)) continue;
        const ctx = await browser.newContext({
          viewport: { width, height },
          colorScheme,
          reducedMotion: 'reduce',
          ...(width < 600 ? { isMobile: true, hasTouch: true } : {}),
        });
        const external = [];
        const pageErrors = [];
        try {
          const auth = await ctx.request.post(`${base}/api/auth/login/password`, {
            data: { username: 'qa-v2', password: 'qa-v2-password' },
          });
          assert.equal(auth.status(), 200);
          const page = await ctx.newPage();
          page.on('pageerror', (e) => pageErrors.push(e.message));
          await page.route('**/*', async (route) => {
            const url = new URL(route.request().url());
            if (url.origin !== base) {
              external.push(url.href);
              await route.abort();
              return;
            }
            if (url.pathname === '/api/auth/me') {
              const res = await route.fetch();
              const body = await res.json();
              if (body && body.user) body.user.diaryEnabled = true;
              await route.fulfill({ response: res, body: JSON.stringify(body) });
              return;
            }
            if (url.pathname === '/api/admin/service-tokens') {
              await route.fulfill({
                status: 200,
                contentType: 'application/json',
                body: JSON.stringify({ tokens: makeTokens() }),
              });
              return;
            }
            if (url.pathname === '/api/diary/hermes-bridge/status') {
              await route.fulfill({
                status: 200,
                contentType: 'application/json',
                body: JSON.stringify(statePayload(st)),
              });
              return;
            }
            await route.continue();
          });

          await page.goto(`${base}/ui-v2.html#/settings/service-tokens`);
          const card = page.locator('[data-diary-lock-state]');
          await card.waitFor({ timeout: 10000 });
          if (colorScheme === 'light') {
            await page.evaluate(() => {
              document.documentElement.classList.remove('dark');
              document.documentElement.setAttribute('data-theme', 'light');
            });
            await page.waitForTimeout(100);
          }
          const actualState = await card.getAttribute('data-diary-lock-state');
          const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
          const file = `${width}x${height}-${colorScheme}-${st}.png`;
          await page.screenshot({ path: path.join(SHOTS, file), fullPage: false });
          results.push({ file, actualState, overflow, external, pageErrors });
          assert.equal(overflow, false, `horizontal overflow at ${file}`);
          assert.deepEqual(external, [], `unexpected external requests at ${file}`);
          assert.deepEqual(pageErrors, [], `page errors at ${file}`);

          if (st === 'ready' && width === 1280 && colorScheme === 'dark') {
            await page.locator(`[data-diary-lock-clear-token="${TOK_LONG}"]`).click();
            await page.locator('[role="alertdialog"]').waitFor();
            const dFile = `1280x800-dark-confirm-dialog.png`;
            await page.screenshot({ path: path.join(SHOTS, dFile), fullPage: false });
            results.push({ file: dFile, actualState: 'confirm-dialog', overflow: false, external: [], pageErrors: [] });
          }
          console.log(`PASS: ${file} (${actualState})`);
        } finally {
          await ctx.close();
        }
      }
    }
    fs.writeFileSync(path.join(SHOTS, 'qa-results.json'), JSON.stringify({ results }, null, 2));
  } finally {
    await browser.close();
    if (server.exitCode === null && server.signalCode === null) {
      server.kill('SIGKILL');
    }
  }
}

run().catch((e) => { console.error(e); process.exitCode = 1; }).finally(() => process.exit(process.exitCode || 0));
