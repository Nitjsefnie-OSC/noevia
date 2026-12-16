#!/usr/bin/env node
// Browser check: Missions and tools against the stub server (QA_MISSIONS=1), desktop 1440 and phone 390. Letters and tools, a reply the server
// turns into a follow-up task, the history drawer with its diff, a confirmed undo, and nothing offered while the switch is off.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agent-missions.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const SIZES = { desktop: { viewport: { width: 1440, height: 900 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, msg) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });

async function startStub(extra) {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', ...extra }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); console.log(`SHOT: ${name}.png`); };
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
}

async function openAt(browser, base, size, hash) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: 'dark' });
  const p = await ctx.newPage();
  const errors = [];
  const asked = [];
  p.on('pageerror', (e) => errors.push(e.message));
  p.on('request', (r) => { const u = new URL(r.url()); if (u.pathname.startsWith('/api/missions')) asked.push(u.pathname); });
  await p.goto(`${base}/#/chat`);
  await signIn(p);
  await p.goto(`${base}/${hash}`);
  await p.waitForTimeout(1200);
  return { ctx, p, errors, asked };
}

async function walk(browser, base, size) {
  const { ctx, p, errors } = await openAt(browser, base, size, '#/agents');
  const link = p.locator('[data-missions-link]');
  await link.waitFor({ state: 'visible', timeout: 15000 });
  check(true, `${size}: Agents links to Missions and tools`);
  await link.click();
  await p.locator('[data-letter]').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await p.locator('[data-missions-page]').count()) === 1, `${size}: the page is up`);
  check((await p.locator('[data-letter]').count()) === 4 && (await p.locator('[data-mission-tool]').count()) === 2, `${size}: four letters and two tools`);
  check((await overflow(p)) <= 1, `${size}: the feed has no sideways scroll`);
  await shot(p, `missions-${size}-feed`);

  const reply = p.locator('[data-letter="l3"]');
  await reply.locator('[data-letter-reply]').click();
  await reply.locator('input').fill('Add a total at the bottom');
  await reply.locator('[data-letter-send]').click();
  await reply.locator('[data-reply-note="task"]').waitFor({ state: 'visible', timeout: 10000 });
  check(true, `${size}: the reply starts a follow-up task (${await reply.locator('[data-reply-note]').innerText()})`);
  check((await overflow(p)) <= 1, `${size}: the reply adds no sideways scroll`);
  await shot(p, `missions-${size}-replied`);

  await p.locator('[data-letter="l3"] [data-letter-change]').click();
  const drawer = p.locator('[data-tool-drawer="disk-report"]');
  await drawer.locator('pre.diff').first().waitFor({ state: 'visible', timeout: 15000 });
  check((await drawer.locator('[data-commit]').count()) === 3, `${size}: the drawer lists three versions`);
  await p.waitForTimeout(600); // the sheet slides in
  const box = await drawer.boundingBox();
  check(box.x >= -1 && box.x + box.width <= SIZES[size].viewport.width + 1, `${size}: the drawer fits the screen (x=${Math.round(box.x)}, ${Math.round(box.width)}px)`);
  check((await overflow(p)) <= 1, `${size}: the drawer adds no sideways scroll`);
  await shot(p, `missions-${size}-drawer`);

  const before = await drawer.locator('[data-commit]').count();
  await drawer.locator('[data-revert]').first().click();
  await drawer.locator('[data-revert-confirm]').waitFor({ state: 'visible', timeout: 10000 });
  check((await drawer.locator('[data-commit]').count()) === before, `${size}: the first press asks before anything changes`);
  await shot(p, `missions-${size}-confirm`);
  await drawer.locator('[data-revert-yes]').click();
  await drawer.locator('[data-revert-note]').waitFor({ state: 'visible', timeout: 10000 });
  check((await drawer.locator('[data-revert-note="ok"]').count()) === 1, `${size}: the undo is accepted (${await drawer.locator('[data-revert-note]').innerText()})`);
  await p.waitForTimeout(500);
  check((await drawer.locator('[data-commit]').count()) === before + 1, `${size}: a confirmed undo adds a new version`);
  await shot(p, `missions-${size}-undone`);

  await p.keyboard.press('Escape');
  await p.waitForTimeout(500);
  check((await drawer.count()) === 0 && (await p.evaluate(() => window.location.hash)) === '#/agents/missions', `${size}: Escape closes the drawer and keeps the page`);
  check((await p.locator('[data-letter]').count()) === 5, `${size}: the undo shows up as a letter`);
  check(errors.length === 0, `${size}: zero page errors (${errors.join('; ')})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no build: run npm run build first`); process.exit(1); }
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    // Each size gets its own stub: an undo changes the synthetic history.
    for (const size of ['desktop', 'phone']) {
      const { child, base } = await startStub({ QA_MISSIONS: '1' });
      try { await walk(browser, base, size); } finally { await stopStub(child); }
    }
    const { child, base } = await startStub({});
    try {
      const { ctx, p, asked } = await openAt(browser, base, 'desktop', '#/agents/missions');
      check((await p.locator('[data-missions-page]').count()) === 0 && (await p.locator('[data-missions-link]').count()) === 0, 'switch off: no page and no link');
      check(asked.length === 0, `switch off: nothing is asked of the server (${asked.join(', ') || 'none'})`);
      await ctx.close();
    } finally { await stopStub(child); }
  } catch (e) { failed++; console.log(`FAIL: ${e.stack || e.message}`); }
  finally { await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'ALL PLAYWRIGHT CHECKS PASSED');
  process.exit(failed ? 1 : 0);
})();
