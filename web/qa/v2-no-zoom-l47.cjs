#!/usr/bin/env node
// L47 slice 2 "No zoom on mobile". Playwright with a mobile user agent (390 wide, touch) against the built app and the synthetic stub server: every
// visible text field on every page (and in the command palette) computes to 16px or more, so iOS does not zoom on focus; the page allows panning and
// pinch-zoom but no double-tap zoom; the viewport meta never disables scaling.
//   npm run build && QA_SHOTS=<dir> node qa/v2-no-zoom-l47.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const PORT = takePort();
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const ROUTES = ['#/chat', '#/agents', '#/agents/tasks', '#/diary', '#/diary/files', '#/projects', '#/projects/new', '#/assistants', '#/make', '#/spaces',
  '#/engine', '#/settings', '#/settings/appearance', '#/settings/account', '#/settings/providers', '#/settings/memory', '#/settings/integrations'];

const fields = (p) => p.evaluate(() => [...document.querySelectorAll('input, textarea, select')]
  .filter((e) => !['checkbox', 'radio', 'range', 'hidden', 'file', 'color'].includes(e.type) && e.getClientRects().length > 0)
  .map((e) => ({ name: e.getAttribute('aria-label') || e.getAttribute('placeholder') || e.name || e.tagName, px: parseFloat(getComputedStyle(e).fontSize) })));

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: ['ignore', 'inherit', 'inherit'] });
  let browser;
  try {
    const base = `http://127.0.0.1:${PORT}`;
    for (let i = 0; i < 100; i++) {
      try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ }
      await new Promise((r) => setTimeout(r, 100));
    }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    const ctx = await browser.newContext({
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true,
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
    });
    const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (login.status() !== 200) throw new Error(`login ${login.status()}`);
    const p = await ctx.newPage();
    // The page editor has its own title and body fields; its address comes from the stub's first Space that holds a page.
    const spaces = (await (await ctx.request.get(`${base}/api/spaces`)).json()).spaces;
    let editor = '';
    for (const space of spaces) {
      const { pages } = await (await ctx.request.get(`${base}/api/spaces/${space.id}/pages`)).json();
      if (pages?.length) { editor = `#/spaces/${space.id}/${pages[0].id}`; break; }
    }
    check(!!editor, `390: the stub has a Space page to edit (${editor || 'none'})`);
    let seen = 0;
    for (const hash of [...ROUTES, ...(editor ? [editor] : [])]) {
      await p.goto(`${base}/ui-v2.html${hash}`);
      await p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(700);
      const list = await fields(p);
      seen += list.length;
      const small = list.filter((f) => f.px < 16);
      if (hash === editor) check(list.length >= 2, `390 ${hash}: the editor shows its title and body fields (${list.length})`);
      check(small.length === 0, `390 ${hash}: ${list.length} fields, none under 16px${small.length ? ` (${small.map((f) => `${f.name}=${f.px}`).join(', ')})` : ''}`);
    }
    check(seen >= 3, `390: the walk met real fields (${seen})`);
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.waitForTimeout(700);
    await p.keyboard.press('Control+k');
    await p.waitForTimeout(500);
    const palette = await fields(p);
    check(palette.length >= 1 && palette.every((f) => f.px >= 16), `390 command palette: fields are 16px or more (${palette.map((f) => `${f.name}=${f.px}`).join(', ')})`);
    if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, 'no-zoom-palette-390.png') }); }
    const touch = await p.evaluate(() => ({ action: getComputedStyle(document.documentElement).touchAction, meta: document.querySelector('meta[name=viewport]').content }));
    check(touch.action === 'manipulation', `390: no double-tap zoom, pinch stays (${touch.action})`);
    check(!/user-scalable|maximum-scale/.test(touch.meta), `390: the viewport never disables scaling (${touch.meta})`);
  } catch (e) {
    failed++;
    console.log(`FAIL: ${e.message}`);
  } finally {
    await browser?.close();
    server.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
