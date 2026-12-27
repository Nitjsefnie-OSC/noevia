#!/usr/bin/env node
// L38 PR 4 "Phone bar fixed" (audit §F row 4). Playwright with a mobile user agent (390 wide, touch) against the built app and the synthetic stub server,
// with Hermes and n8n answering. Checks: the bottom bar reads Agents, Chat, Diary, Settings on every page; the lit tab is the place you are in, or on
// the engine's page the one you came from; there is exactly one mode control (no .mode-switch, no header row); each tab's menu holds its list, with Stop all agents
// at the foot of the Agents one; the apps are at the top of Settings, and an open app has its menu button and its own-tab link. (The swipe: v2-phone-menus.cjs.) At 1440 the slim menu is
// there and the bar is not. Screenshots at 390 and 1440 when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-bar-l38.cjs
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
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `fix-f4-${name}.png`) });
  console.log(`SHOT: fix-f4-${name}.png`);
};

async function startStub(port, env) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: ['ignore', 'inherit', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

async function signedInPage(browser, base, opts) {
  const ctx = await browser.newContext(opts);
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  return { ctx, p, errors };
}

const bar = (p) => p.locator('nav[data-phone-tabs]');
const names = (p) => bar(p).locator('button').allInnerTexts().then((a) => a.map((s) => s.trim().split('\n')[0]));
const lit = (p) => bar(p).locator('button[aria-current]').evaluateAll((els) => els.map((e) => e.getAttribute('data-phone-tab')));
const hashOf = (p) => p.evaluate(() => window.location.hash);
const goTo = async (p, base, hash) => { await p.goto(`${base}/ui-v2.html${hash}`); await bar(p).waitFor({ state: 'visible', timeout: 15000 }); await p.waitForTimeout(600); };
const READ = ['Agents', 'Chat', 'Diary', 'Settings'];

async function phone(browser, base) {
  const { ctx, p, errors } = await signedInPage(browser, base, {
    viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true, colorScheme: 'light',
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
  });
  const seen = {};
  for (const hash of ['#/agents', '#/chat', '#/diary', '#/settings', '#/engine']) {
    await goTo(p, base, hash);
    seen[hash] = await names(p);
    check(JSON.stringify(seen[hash]) === JSON.stringify(READ), `390 ${hash}: the bar reads ${READ.join(' · ')} (${seen[hash].join(' · ')})`);
    check(await p.locator('.mode-switch').count() === 0, `390 ${hash}: no top mode switch`);
    check(await p.locator('.mode-header').count() === 0 && await p.locator('[data-workspace-bar]').count() === 0, `390 ${hash}: no header row and no workspace row at the top`);
    if (hash === '#/agents') await shot(p, 'agents-390');
    if (hash === '#/chat') await shot(p, 'chat-390');
  }
  // The lit tab is the mode: Agents and Chat light their own; Settings and Engine keep the mode you came from.
  await goTo(p, base, '#/agents');
  check(JSON.stringify(await lit(p)) === '["agent"]', '390: on Agents the Agents tab is lit');
  await bar(p).locator('button[data-phone-tab="classic"]').tap();
  await p.waitForTimeout(500);
  check(JSON.stringify(await lit(p)) === '["classic"]' && (await hashOf(p)).startsWith('#/chat'), `390: Chat tab opens Chat and is lit (${await hashOf(p)})`);

  // Each tab's menu holds its list, and every row in it is a 44 px target.
  for (const [hash, mode] of [['#/agents', 'agents'], ['#/chat', 'chat'], ['#/diary', 'diary']]) {
    await goTo(p, base, hash);
    await p.locator('main [data-menu-button]').tap();
    const menu = p.locator(`[role="dialog"][data-phone-menu="${mode}"]`);
    await menu.waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForTimeout(700);
    check(await menu.locator(`[data-rail-list="${mode}"]`).count() === 1, `390 ${mode}: the menu holds the ${mode} list`);
    if (mode === 'agents') {
      const stop = await menu.locator('[data-agent-stop]').boundingBox();
      check(!!stop && stop.y + stop.height <= 845, `390 Agents: Stop all agents is on screen without scrolling (${stop ? Math.round(stop.y + stop.height) : 'none'})`);
    }
    const sizes = await menu.locator('.nav-i, .recent, .rail-search, .icon-btn').evaluateAll((els) => els.map((e) => ({ t: (e.getAttribute('aria-label') || e.textContent || '').trim().slice(0, 24), h: Math.round(e.getBoundingClientRect().height * 10) / 10 })));
    check(sizes.length >= 3 && sizes.every((r) => r.h >= 44), `390 ${mode}: every row is 44 px or more (${sizes.map((r) => `${r.t}=${r.h}`).join(', ')})`);
    await shot(p, `menu-${mode}-390`);
    await p.keyboard.press('Escape');
    await p.waitForTimeout(600);
  }

  // While something runs, the Agents page carries Stop all agents (phone only) alongside the mobile Tasks pill.
  await goTo(p, base, '#/agents');
  const stopBtn = p.locator('[data-everything-feed] [data-running-stop]');
  if (await stopBtn.count()) {
    const hs = await stopBtn.evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().height)));
    check(hs.length === 1 && hs[0] >= 44, `390: the Agents page has Stop all agents (${hs.join(',')} px)`);
    await shot(p, 'running-agents-390');
  } else console.log('NOTE: the stub shows no running task; the running-stop checks are in the jsdom test');

  // Flat tabs (approved drawing, 2026-12-21): nothing behind them, 44 px targets, one short line above the tab you are in.
  const flat = await bar(p).evaluate((nav) => {
    const line = (b) => { const c = getComputedStyle(b, '::after'); return c.content === 'none' ? null : { w: c.width, h: c.height, bg: c.backgroundColor }; };
    const tabs = [...nav.querySelectorAll('button')];
    return { capsule: getComputedStyle(nav, '::before').content, h: Math.round(nav.getBoundingClientRect().height), small: tabs.filter((b) => b.getBoundingClientRect().height < 44 || b.getBoundingClientRect().width < 44).length, lines: tabs.map(line).filter(Boolean), lit: tabs.filter((b) => b.getAttribute('aria-current') === 'page').length, fills: tabs.filter((b) => !/, 0\)$|transparent/.test(getComputedStyle(b).backgroundColor)).length };
  });
  check(flat.capsule === 'none' && flat.fills === 0 && flat.h === 56 && flat.small === 0 && flat.lit === 1 && flat.lines.length === 1 && flat.lines[0].w === '24px' && flat.lines[0].h === '2px', `390: flat tabs with one short line on the lit one (${JSON.stringify(flat)})`);

  // Settings is a tab: the account, the models and the apps first; leaving it goes back to where you were.
  await goTo(p, base, '#/agents/tasks');
  await bar(p).locator('button[data-phone-tab="settings"]').tap();
  const links = p.locator('[data-phone-settings-links]');
  await links.waitFor({ state: 'visible', timeout: 8000 });
  await links.locator('[data-phone-link="n8n"]').waitFor({ timeout: 5000 });
  const rows = await links.locator('[data-phone-link]').evaluateAll((els) => els.map((e) => ({ id: e.getAttribute('data-phone-link'), h: Math.round(e.getBoundingClientRect().height) })));
  check(rows.map((r) => r.id).join() === 'account,engine,hermes,n8n' && rows.every((r) => r.h >= 44), `390: Settings starts with the account, the models and the apps (${JSON.stringify(rows)})`);
  check(JSON.stringify(await lit(p)) === '["settings"]' && JSON.stringify(await names(p)) === JSON.stringify(READ), '390: the Settings tab is lit and the bar is unchanged');
  await shot(p, 'settings-390');
  await bar(p).locator('button[data-phone-tab="agent"]').tap();
  await p.waitForTimeout(500);
  check((await hashOf(p)) === '#/agents/tasks', `390: Agents is where it was (${await hashOf(p)})`);

  // An app opens from its row and the bar stays.
  await bar(p).locator('button[data-phone-tab="settings"]').tap();
  await links.locator('[data-phone-link="hermes"]').tap();
  await p.waitForFunction(() => window.location.hash === '#/workspace/hermes', null, { timeout: 8000 }).catch(() => {});
  await p.waitForTimeout(600);
  check((await hashOf(p)) === '#/workspace/hermes', `390: Hermes opens from Settings (${await hashOf(p)})`);
  check(await p.locator('[data-workspace-bar]').count() === 0, '390: with an app open there is still no workspace row at the top');
  const newTab = p.locator('main a[data-workspace-new-tab]');
  check(await newTab.count() === 1 && (await newTab.getAttribute('href')) === '/app/hermes/' && (await newTab.getAttribute('target')) === '_blank' && await p.locator('main [data-menu-button]').count() === 1, '390: an open app has its menu button and "Open in a new tab"');
  await shot(p, 'hermes-390');
  const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  check(overflow <= 0, `390: no sideways scroll (${overflow})`);

  // The 88 px two-row header is gone: the first thing on the page is the page itself.
  await goTo(p, base, '#/chat');
  const top = await p.evaluate(() => { const m = document.querySelector('main'); return m ? Math.round(m.getBoundingClientRect().top) : -1; });
  check(top >= 0 && top <= 56, `390: the page starts at ${top}px from the top (it was 88 with the workspace row)`);
  check(errors.length === 0, `390: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function desktop(browser, base) {
  const { ctx, p, errors } = await signedInPage(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
  await p.goto(`${base}/ui-v2.html#/agents`);
  await p.locator('.slim-menu').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(700);
  check(await p.locator('nav[data-phone-tabs]').count() === 0, '1440: no phone bar');
  const modes = await p.locator('.slim-menu [data-mode]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
  check(JSON.stringify(modes) === JSON.stringify(['agent', 'classic', 'diary', 'make', 'settings']), `1440: the slim menu is Agents, Chat, Diary, Make, Settings (${modes.join(', ')})`);
  check(await p.locator('[data-workspace]').count() === 0, '1440: no workspace row at the top');
  await shot(p, 'agents-1440');
  check(errors.length === 0, `1440: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const port = takePort(), base = `http://127.0.0.1:${port}`;
  const ws = await startStub(port, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,n8n' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await phone(browser, base);
    await desktop(browser, base);
  } catch (e) {
    failed++;
    console.log(`FAIL: ${String((e && e.stack) || e)}`);
  } finally {
    if (browser) await browser.close();
    ws.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
