#!/usr/bin/env node
// L38 PR 2 "Fix mode return + add Diary to the switch" (and L38-063). Playwright against the built app and the synthetic stub server.
// Checks: the computer's slim menu holds Agents, Chat, Diary, Make and Settings and sits in the same place at 820 / 1280 / 1700; Chat -> Models -> Agents -> Chat ends on a chat page;
// from Diary, Chat leaves Diary; Settings is marked while it is open; there is one menu (no second Chat | Agent segment in the chat);
// with Agents off for the account, a link to #/agents opens one plain panel. Screenshots at 1440 and 390 (mobile UA) when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-mode-switch-l38-f1.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

async function startStub(port, env) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', ...env }, stdio: ['ignore', 'inherit', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

const segments = (p) => p.locator('.slim-menu [data-mode]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
const pressed = (p) => p.locator('.slim-menu [data-mode][aria-current]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
const box = (p) => p.locator('.slim-menu').boundingBox();
const hashOf = (p) => p.evaluate(() => window.location.hash);
const nav = async (p, hash) => { await p.evaluate((h) => { window.location.hash = h; }, hash); await p.waitForTimeout(350); };

async function signedInPage(browser, base, opts) {
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`page error: ${e.message}`));
  return { ctx, p };
}

async function widthsAndFlow(browser, base) {
  // ── The switch holds its place at 820 / 1280 / 1700 ──
  const found = [];
  for (const width of [820, 1280, 1700]) {
    const { ctx, p } = await signedInPage(browser, base, { viewport: { width, height: 900 }, colorScheme: 'light' });
    for (const hash of ['#/chat', '#/agents', '#/engine']) {
      await p.goto(`${base}/ui-v2.html${hash}`);
      await p.locator('.slim-menu').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(400);
      const b = await box(p);
      found.push({ width, hash, left: b.x, width_: b.width, centre: b.x + b.width / 2 });
      check(b.x === 0 && b.y === 0 && b.height === 900, `${width} ${hash}: the menu is at the left edge, the whole height`);
    }
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.locator('.slim-menu').waitFor({ state: 'visible' });
    await shot(p, `fix-f1-switch-${width}`);
    await ctx.close();
  }
  check(new Set(found.map((f) => f.width_.toFixed(1))).size === 1, `the menu is the same width at every size and on every page (${[...new Set(found.map((f) => f.width_.toFixed(1)))].join(', ')} px)`);

  // ── Flow at 1440 ──
  const { ctx, p } = await signedInPage(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
  await p.goto(`${base}/ui-v2.html#/chat`);
  await p.locator('.slim-menu').waitFor({ state: 'visible', timeout: 15000 });
  // The menu keeps an empty place until the server has said whether Agents is on: it is complete once that place is gone.
  await p.locator('.slim-menu [data-waiting]').waitFor({ state: 'detached', timeout: 15000 }).catch(() => undefined);
  check(JSON.stringify(await segments(p)) === JSON.stringify(['agent', 'classic', 'code', 'diary', 'make', 'settings']), 'the menu is Agents, Chat, Code, Diary, Make, Settings');
  check(await p.locator('.slim-menu').count() === 1, 'one menu on the page');
  check(await p.locator('[role="tablist"][aria-label="Chat or Agent"]').count() === 0, 'no second Chat | Agent segment under the composer');
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }).catch(() => undefined);
  await shot(p, 'fix-f1-switch-chat-1440');
  await nav(p, '#/engine');
  check((await pressed(p)).join() === 'settings', 'Models is a Settings page: Settings is the current entry');
  check(await p.locator('.slim-menu[aria-label]').evaluate((e) => e.tagName === 'NAV') && await p.locator('.slim-menu [aria-pressed]').count() === 0, 'the menu is a nav with no toggle buttons');
  await shot(p, 'fix-f1-switch-engine-1440');
  // Settings S3 (62e3c0fcf) opens #/engine as a desktop Settings modal; close it before clicking the header switch.
  if (await p.locator('[data-settings-modal]').count()) {
    await p.keyboard.press('Escape');
    await p.locator('[data-settings-modal]').waitFor({ state: 'detached', timeout: 5000 });
  }
  await p.locator('.slim-menu [data-mode="agent"]').click();
  await p.waitForTimeout(500);
  check((await hashOf(p)).startsWith('#/agents'), `Agents opens (${await hashOf(p)})`);
  await p.locator('.slim-menu [data-mode="classic"]').click();
  await p.waitForTimeout(500);
  check((await hashOf(p)).startsWith('#/chat'), `Chat -> Models -> Agents -> Chat ends on a chat page (${await hashOf(p)})`);
  await nav(p, '#/settings/layout');
  check((await pressed(p)).join() === 'settings', 'Settings is marked while it is open');
  await p.keyboard.press('Escape');
  await p.waitForTimeout(500);
  check((await pressed(p)).join() === 'classic', 'and closing it shows the place you were in');
  await nav(p, '#/diary');
  check((await pressed(p)).join() === 'diary', 'Diary shows Diary as the current mode');
  await shot(p, 'fix-f1-switch-diary-1440');
  await p.locator('.slim-menu [data-mode="classic"]').click();
  await p.waitForTimeout(500);
  check(!(await hashOf(p)).startsWith('#/diary') && (await hashOf(p)).startsWith('#/chat'), `from Diary, Chat leaves Diary (${await hashOf(p)})`);
  await ctx.close();

  // ── Phone (mobile UA) ──
  const phone = await signedInPage(browser, base, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light',
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1' });
  await phone.p.goto(`${base}/ui-v2.html#/chat`);
  await phone.p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 15000 });
  await phone.p.waitForTimeout(500);
  // L38 PR 4: below the desktop breakpoint the bottom bar is the one mode control; the top switch is not drawn.
  check(await phone.p.locator('.slim-menu').count() === 0, '390: no slim menu (the bottom bar is the one mode control)');
  const barNames = (await phone.p.locator('nav[data-phone-tabs] button').allInnerTexts()).map((x) => x.trim().split('\n')[0]);
  // The same order in every mode; a mode the account does not have (Agents off, Diary off) has no tab.
  check(['Agents', 'Chat', 'Code', 'Diary', 'Settings'].filter((n) => barNames.includes(n)).join() === barNames.join() && barNames.includes('Chat') && barNames.at(-1) === 'Settings', `390: the bar reads ${barNames.join(', ')} (Agents, Chat, Code, Diary, Settings in that order)`);
  await shot(phone.p, 'fix-f1-switch-390');
  await phone.ctx.close();
}

// ── Hermes + n8n set up (the owner's phone): the workspace tabs stay on one row and the switch does not grow or slide ──
async function workspaces(browser, base) {
  const phoneUA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1';
  for (const width of [360, 375, 390, 430, 520, 577, 583, 589, 600, 820, 1440]) {
    const phone = width <= 430;
    const opts = phone ? { viewport: { width, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light', userAgent: phoneUA } : { viewport: { width, height: 900 }, colorScheme: 'light' };
    const { ctx, p } = await signedInPage(browser, base, opts);
    // Sample the switch's width from the first paint on: it must never change (no 2 -> 3 segment grow).
    await p.addInitScript(() => {
      window.__w = new Set();
      const tick = () => { const e = document.querySelector('.slim-menu'); if (e) window.__w.add(Math.round(e.getBoundingClientRect().width)); requestAnimationFrame(tick); };
      requestAnimationFrame(tick);
    });
    await p.goto(`${base}/ui-v2.html#/chat`);
    if (width < 768) {
      // Phone layout (L38 PR 4): no top switch and no workspace row; the apps are rows at the top of Settings.
      await p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(900);
      check(await p.locator('.slim-menu, .mode-header').count() === 0, `${width}: no slim menu and no header row`);
      check(await p.locator('[data-workspace]').count() === 0, `${width}: the workspace row is not at the top`);
      await p.locator('button[data-phone-tab="settings"]').click();
      await p.locator('[data-phone-link="hermes"]').waitFor({ state: 'visible', timeout: 15000 });
      check(await p.locator('[data-phone-link="hermes"], [data-phone-link="n8n"]').count() === 2, `${width}: Hermes and n8n are rows at the top of Settings`);
      if (width === 390) await shot(p, 'fix-f1-ws-390');
      await ctx.close();
      continue;
    }
    await p.locator('.slim-menu [data-mode="agent"]').waitFor({ state: 'visible', timeout: 15000 });
    await p.waitForTimeout(900);
    check(await p.locator('[data-workspace], .mode-header').count() === 0, `${width}: no row of apps at the top`);
    const widths = await p.evaluate(() => [...window.__w]);
    check(widths.length === 1 && widths[0] === 66, `${width}: the menu is one width from the first paint (${widths.join(', ')} px)`);
    // Each entry is on screen, big enough to hit, and none lies over another.
    const bad = await p.evaluate(() => {
      const all = [...document.querySelectorAll('.slim-menu [data-mode]')].map((e) => e.getBoundingClientRect());
      return all.filter((r, i) => r.left < 0 || r.right > 66.5 || r.bottom > innerHeight + 0.5 || r.width < 43.5 || r.height < 43.5 || (i > 0 && r.top < all[i - 1].bottom - 0.5)).length;
    });
    check(bad === 0, `${width}: no entry is clipped, squeezed or under another`);
    if (width === 390 || width === 1440) await shot(p, `fix-f1-ws-${width}`);
    await ctx.close();
  }
}

async function offState(browser, base) {
  for (const [name, opts] of [['1440', { viewport: { width: 1440, height: 900 }, colorScheme: 'light' }], ['390', { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light' }]]) {
    const { ctx, p } = await signedInPage(browser, base, opts);
    const agentCalls = [];
    p.on('request', (r) => { if (/\/api\/agents\//.test(r.url())) agentCalls.push(r.url()); });
    await p.goto(`${base}/ui-v2.html#/agents`);
    const panel = p.locator('[data-agents-off]');
    await panel.waitFor({ state: 'visible', timeout: 15000 });
    check(/Agents isn't switched on for this account/.test(await panel.innerText()), `${name}: Agents off for the account: one plain panel says so`);
    check(await panel.count() === 1, `${name}: exactly one panel`);
    check(agentCalls.length === 0, `${name}: no /api/agents request at all (${agentCalls.length})`);
    await shot(p, `fix-f1-agents-off-${name}`);
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
    check(!(await segments(p)).includes('agent'), `${name}: from Chat the menu offers no Agents entry`);
    await ctx.close();
  }
}

(async () => {
  const [onPort, offPort, wsPort] = [takePort(), takePort(), takePort()];
  const on = await startStub(onPort, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' });
  const off = await startStub(offPort, {});
  const ws = await startStub(wsPort, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,n8n' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await widthsAndFlow(browser, `http://127.0.0.1:${onPort}`);
    await workspaces(browser, `http://127.0.0.1:${wsPort}`);
    await offState(browser, `http://127.0.0.1:${offPort}`);
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
    on.kill(); off.kill(); ws.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
