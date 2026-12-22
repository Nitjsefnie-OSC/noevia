#!/usr/bin/env node
// L38 PR 4 "Phone bar fixed" (audit §F row 4). Playwright with a mobile user agent (390 wide, touch) against the built app and the synthetic stub server,
// with Hermes and n8n answering. Checks: the bottom bar reads Agents, Chat, Diary, More in Agents, Chat, Diary, Settings and Engine; the lit tab is the
// mode; Settings (opened from the More sheet's profile button) never changes the mode; there is exactly one mode control (no .mode-switch, no header row);
// the workspace row (Noevia, Hermes, n8n) is in More and opens an app; More has no Stop all or other destructive row. At 1440 the desktop switch is still
// there and the bar is not. Screenshots at 390 and 1440 when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-bar-l38.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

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
const READ = ['Agents', 'Chat', 'Diary', 'More'];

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

  // L47: no sidebar on a phone. More holds the mode's list, Stop all first in Agents, and every row in it is a 44 px target.
  await goTo(p, base, '#/agents');
  check(await p.locator('button.menu-btn').count() === 0, '390: no menu button (no sidebar)');
  for (const [hash, mode] of [['#/agents', 'agents'], ['#/chat', 'chat'], ['#/diary', 'diary']]) {
    await goTo(p, base, hash);
    await bar(p).locator('button[data-phone-tab="more"]').tap();
    const sheetEl = p.locator('[data-more-sheet]');
    await sheetEl.waitFor({ state: 'visible', timeout: 5000 });
    await p.waitForTimeout(700);
    check(await sheetEl.locator(`[data-more-mode="${mode}"] [data-rail-list="${mode}"]`).count() === 1, `390 ${mode}: More holds the ${mode} list`);
    if (mode === 'agents') {
      const first = await sheetEl.locator('[data-rail-list="agents"] > *').first().evaluate((el) => ({ stop: el.hasAttribute('data-agent-stop'), text: (el.textContent || '').trim() }));
      check(first.stop && /Stop all agents/.test(first.text), `390 Agents: Stop all agents is first in the list (${first.text.slice(0, 40)})`);
    }
    const sizes = await sheetEl.locator('.more-mode .nav-i, .more-mode .recent, .more-foot .profile, .more-tile').evaluateAll((els) => els.map((e) => ({ t: (e.textContent || '').trim().slice(0, 24), h: Math.round(e.getBoundingClientRect().height * 10) / 10 })));
    check(sizes.length >= 3 && sizes.every((r) => r.h >= 44), `390 ${mode}: every row, tile and the profile button is 44 px or more (${sizes.map((r) => `${r.t}=${r.h}`).join(', ')})`);
    const foot = await sheetEl.locator('.more-foot').boundingBox();
    check(!!foot && foot.y + foot.height <= 844 + 1, `390 ${mode}: the account row is on screen without scrolling (${foot ? Math.round(foot.y + foot.height) : 'none'})`);
    await shot(p, `more-${mode}-390`);
    await p.keyboard.press('Escape');
    await p.waitForTimeout(400);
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

  // More: the workspace row, no destructive row; the profile button is the one way to Settings, and it keeps the mode.
  await goTo(p, base, '#/agents');
  await bar(p).locator('button[data-phone-tab="more"]').tap();
  const sheet = p.locator('[data-more-sheet]');
  await sheet.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(500);
  const rows = await sheet.locator('[data-more-workspace]').evaluateAll((els) => els.map((e) => e.getAttribute('data-more-workspace')));
  check(JSON.stringify(rows) === JSON.stringify(['noevia', 'hermes', 'n8n']), `390: More holds the workspace row (${rows.join(', ')})`);
  const home = sheet.locator('a[data-more-workspace="noevia"][data-brand-home]');
  check(await home.count() === 1 && (await home.getAttribute('href')) === '#/agents' && (await home.getAttribute('aria-label')) === 'Noevia home', '390: the Noevia row in More is the logo-as-home link (#3984)');
  const tiles = await sheet.locator('.more-tiles .more-tile').evaluateAll((els) => els.map((e) => e.getAttribute('data-more-workspace') ?? e.getAttribute('data-more-page') ?? 'engine'));
  check(tiles.slice(0, 4).join(',') === 'noevia,hermes,n8n,projects', `390: one tile grid, the apps then the pages (${tiles.join(' | ')})`);
  const profileH = await sheet.locator('[data-profile-button]').evaluate((e) => Math.round(e.getBoundingClientRect().height));
  check(profileH >= 44, `390: the profile button in More is 44 px or more (${profileH})`);
  check(await sheet.locator('[data-more-new-tab]').count() === 0, '390: no new-tab row while Noevia itself is open');
  const text = (await sheet.locator('.more-tiles').allInnerTexts()).join(' ').toLowerCase();
  check(!/stop|pause|delete|remove|sign out/.test(text), `390: no destructive item among the tiles (${text.replace(/\s+/g, ' ').slice(0, 120)})`);
  check(await sheet.locator('[data-profile-button]').count() === 1, '390: one profile button in More');
  await shot(p, 'more-390');
  await sheet.locator('[data-profile-button]').tap();
  const settingsItem = p.getByRole('menuitem', { name: 'Settings' });
  await settingsItem.waitFor({ state: 'visible', timeout: 5000 });
  await settingsItem.tap();
  await p.waitForFunction(() => window.location.hash.startsWith('#/settings'), null, { timeout: 8000 }).catch(() => {});
  await p.waitForTimeout(600);
  check((await hashOf(p)).startsWith('#/settings'), `390: Settings opened (${await hashOf(p)})`);
  check(JSON.stringify(await lit(p)) === '["agent"]', '390: opening Settings from Agents leaves Agents lit');
  check(JSON.stringify(await names(p)) === JSON.stringify(READ), '390: and the bar is unchanged');
  await shot(p, 'settings-from-agents-390');

  // An app opens from its More row and the bar stays.
  await goTo(p, base, '#/chat');
  await bar(p).locator('button[data-phone-tab="more"]').tap();
  await sheet.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(400);
  await sheet.locator('[data-more-workspace="hermes"]').tap();
  await p.waitForFunction(() => window.location.hash === '#/workspace/hermes', null, { timeout: 8000 }).catch(() => {});
  await p.waitForTimeout(600);
  check((await hashOf(p)) === '#/workspace/hermes', `390: Hermes opens from More (${await hashOf(p)})`);
  check(await p.locator('[data-workspace-bar]').count() === 0, '390: with an app open there is still no workspace row at the top');
  await bar(p).locator('button[data-phone-tab="more"]').tap();
  await sheet.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(400);
  const newTab = sheet.locator('a[data-more-new-tab]');
  check(await newTab.count() === 1 && (await newTab.getAttribute('href')) === '/app/hermes/' && (await newTab.getAttribute('target')) === '_blank', '390: with Hermes open, More keeps "Open in a new tab" (opens /app/hermes/ in its own tab)');
  await shot(p, 'more-hermes-390');
  await p.keyboard.press('Escape');
  await p.waitForTimeout(400);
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
  await p.locator('.mode-switch').waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(700);
  check(await p.locator('nav[data-phone-tabs]').count() === 0, '1440: no phone bar');
  const modes = await p.locator('.mode-switch [data-mode]').evaluateAll((els) => els.map((e) => e.getAttribute('data-mode')));
  // PR #4002 (ff3c5bad9) added Make as the fourth desktop mode segment.
  check(JSON.stringify(modes) === JSON.stringify(['agent', 'classic', 'diary', 'make']), `1440: the desktop switch is Agents, Chat, Diary, Make (${modes.join(', ')})`);
  check(await p.locator('[data-workspace]').count() === 3, '1440: the workspace row is still at the top');
  await shot(p, 'agents-1440');
  check(errors.length === 0, `1440: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const ws = await startStub(31862, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,n8n' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await phone(browser, 'http://127.0.0.1:31862');
    await desktop(browser, 'http://127.0.0.1:31862');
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
