#!/usr/bin/env node
// L38 PR 2 "Fix mode return + add Diary to the switch" (and L38-063). Playwright against the built app and the synthetic stub server.
// Checks: the switch is Agents | Chat | Diary and sits in the same place (centred, same width) at 820 / 1280 / 1700; Chat -> Models -> Agents -> Chat ends on a chat page;
// from Diary, Chat leaves Diary; the switch shows the current mode on Engine and Settings; there is one switch (no second Chat | Agent segment in the chat);
// with Agents off for the account, a link to #/agents opens one plain panel. Screenshots at 1440 and 390 (mobile UA) when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-mode-switch-l38-f1.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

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

const segments = (p) => p.locator('.mode-switch [data-mode]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
const pressed = (p) => p.locator('.mode-switch [data-mode][aria-current]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
const box = (p) => p.locator('.mode-switch').boundingBox();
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
      await p.locator('.mode-switch').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(400);
      const b = await box(p);
      found.push({ width, hash, left: b.x, width_: b.width, centre: b.x + b.width / 2 });
      check(Math.abs(b.x + b.width / 2 - width / 2) <= 1, `${width} ${hash}: the switch is centred in the window (centre ${(b.x + b.width / 2).toFixed(1)} of ${width / 2})`);
    }
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.locator('.mode-switch').waitFor({ state: 'visible' });
    await shot(p, `fix-f1-switch-${width}`);
    await ctx.close();
  }
  check(new Set(found.map((f) => f.width_.toFixed(1))).size === 1, `the switch is the same width at every size and on every page (${[...new Set(found.map((f) => f.width_.toFixed(1)))].join(', ')} px)`);

  // ── Flow at 1440 ──
  const { ctx, p } = await signedInPage(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
  await p.goto(`${base}/ui-v2.html#/chat`);
  await p.locator('.mode-switch').waitFor({ state: 'visible', timeout: 15000 });
  // PR #4002 (ff3c5bad9) added Make as the fourth desktop mode segment.
  check(JSON.stringify(await segments(p)) === JSON.stringify(['agent', 'classic', 'diary', 'make']), 'the switch is Agents | Chat | Diary | Make');
  check(await p.locator('.mode-switch').count() === 1, 'one switch on the page');
  check(await p.locator('[role="tablist"][aria-label="Chat or Agent"]').count() === 0, 'no second Chat | Agent segment under the composer');
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }).catch(() => undefined);
  await shot(p, 'fix-f1-switch-chat-1440');
  await nav(p, '#/engine');
  check((await pressed(p)).join() === 'classic', 'Models opened from Chat shows Chat as the current mode');
  check(await p.locator('.mode-switch[aria-label]').evaluate((e) => e.tagName === 'NAV') && await p.locator('.mode-switch [aria-pressed]').count() === 0, 'the switch is a nav with no toggle buttons');
  check(await p.locator('.mode-switch [data-mode="classic"]').getAttribute('aria-current') === 'true', 'on Engine (no mode of its own) Chat is aria-current="true", not "page"');
  await shot(p, 'fix-f1-switch-engine-1440');
  // Settings S3 (62e3c0fcf) opens #/engine as a desktop Settings modal; close it before clicking the header switch.
  if (await p.locator('[data-settings-modal]').count()) {
    await p.keyboard.press('Escape');
    await p.locator('[data-settings-modal]').waitFor({ state: 'detached', timeout: 5000 });
  }
  await p.locator('.mode-switch [data-mode="agent"]').click();
  await p.waitForTimeout(500);
  check((await hashOf(p)).startsWith('#/agents'), `Agents opens (${await hashOf(p)})`);
  await p.locator('.mode-switch [data-mode="classic"]').click();
  await p.waitForTimeout(500);
  check((await hashOf(p)).startsWith('#/chat'), `Chat -> Models -> Agents -> Chat ends on a chat page (${await hashOf(p)})`);
  await nav(p, '#/settings/layout');
  check((await pressed(p)).join() === 'classic', 'Settings shows the mode you were in');
  await nav(p, '#/diary');
  check((await pressed(p)).join() === 'diary', 'Diary shows Diary as the current mode');
  await shot(p, 'fix-f1-switch-diary-1440');
  await p.locator('.mode-switch [data-mode="classic"]').click();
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
  check(await phone.p.locator('.mode-switch').count() === 0, '390: no top mode switch (the bottom bar is the one mode control)');
  const barNames = (await phone.p.locator('nav[data-phone-tabs] button').allInnerTexts()).map((x) => x.trim().split('\n')[0]);
  // The same order in every mode; a mode the account does not have (Agents off, Diary off) has no tab.
  check(['Agents', 'Chat', 'Diary', 'More'].filter((n) => barNames.includes(n)).join() === barNames.join() && barNames.includes('Chat') && barNames.at(-1) === 'More', `390: the bar reads ${barNames.join(', ')} (Agents, Chat, Diary, More in that order)`);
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
      const tick = () => { const e = document.querySelector('.mode-switch'); if (e) window.__w.add(Math.round(e.getBoundingClientRect().width)); requestAnimationFrame(tick); };
      requestAnimationFrame(tick);
    });
    await p.goto(`${base}/ui-v2.html#/chat`);
    if (width < 768) {
      // Phone layout (L38 PR 4): no top switch and no workspace row; the apps are rows in More.
      await p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(900);
      check(await p.locator('.mode-switch').count() === 0 && await p.locator('.mode-header').count() === 0, `${width}: no top switch and no header row`);
      check(await p.locator('[data-workspace]').count() === 0, `${width}: the workspace row is not at the top`);
      await p.locator('button[data-phone-tab="more"]').click();
      await p.locator('[data-more-workspaces]').waitFor({ state: 'visible', timeout: 15000 });
      check(await p.locator('[data-more-workspace]').count() === 3, `${width}: Noevia, Hermes and n8n are rows in More`);
      if (width === 390) await shot(p, 'fix-f1-ws-390');
      await ctx.close();
      continue;
    }
    await p.locator('.mode-switch [data-mode]').first().waitFor({ state: 'visible', timeout: 15000 });
    await p.locator('[data-workspace]').nth(2).waitFor({ state: 'visible', timeout: 15000 });
    await p.waitForTimeout(900);
    const ys = await p.locator('[data-workspace]').evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().y)));
    check(ys.length === 3 && Math.max(...ys) - Math.min(...ys) <= 1, `${width}: Noevia, Hermes and n8n share one row (y ${ys.join(', ')})`);
    const header = await p.locator('.mode-header').boundingBox();
    check(header.height <= 100, `${width}: the header is at most two rows (${header.height.toFixed(0)} px)`);
    const widths = await p.evaluate(() => [...window.__w]);
    // PR #4002 (ff3c5bad9): 4 segments x 5.5rem = 352px (was 3 x 5.5rem = 264px).
    check(widths.length === 1 && widths[0] === 352, `${width}: the switch is one width from the first paint (${widths.join(', ')} px)`);
    const b = await box(p);
    check(Math.abs(b.x + b.width / 2 - width / 2) <= 1 && b.x >= 0 && b.x + b.width <= width, `${width}: the switch is centred and on screen (x ${b.x.toFixed(1)})`);
    // Not clipped, squeezed or hidden under the switch: each tab is on screen, at least 44 px wide, and does not overlap the switch.
    const bad = await p.evaluate(() => {
      const sw = document.querySelector('.mode-switch').getBoundingClientRect();
      return [...document.querySelectorAll('[data-workspace]')].filter((e) => {
        const r = e.getBoundingClientRect();
        const overlap = r.left < sw.right && r.right > sw.left && r.top < sw.bottom && r.bottom > sw.top;
        return r.left < 0 || r.right > window.innerWidth + 0.5 || r.width < 43.5 || r.height < 43.5 || overlap;
      }).length;
    });
    check(bad === 0, `${width}: no workspace tab is clipped, squeezed or under the switch`);
    // The label never outgrows its tab (Hermes used to narrow to about 53 px at 577-589 px): only where the name is shown.
    if (width >= 577) {
      const tight = await p.evaluate(() => [...document.querySelectorAll('[data-workspace]')].filter((e) => {
        const n = e.querySelector('.workspace-name') || e;
        if (n !== e && n.offsetWidth <= 1) return false; // home is its mark alone here: the name is for screen readers
        const r = document.createRange(); r.selectNodeContents(n);
        return r.getBoundingClientRect().width > e.getBoundingClientRect().width - 1;
      }).length);
      check(tight === 0, `${width}: every workspace label fits its tab`);
    }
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
    check(!(await segments(p)).includes('agent'), `${name}: from Chat the switch offers no Agents segment`);
    await ctx.close();
  }
}

(async () => {
  const on = await startStub(31851, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' });
  const off = await startStub(31852, {});
  const ws = await startStub(31853, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,n8n' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await widthsAndFlow(browser, 'http://127.0.0.1:31851');
    await workspaces(browser, 'http://127.0.0.1:31853');
    await offState(browser, 'http://127.0.0.1:31852');
  } catch (e) {
    fail(String((e && e.stack) || e));
  } finally {
    if (browser) await browser.close();
    on.kill(); off.kill(); ws.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
