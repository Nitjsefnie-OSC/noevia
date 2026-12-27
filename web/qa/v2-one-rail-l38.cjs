#!/usr/bin/env node
// L38 PR 3 "One sidebar skeleton + profile footer" (audit §F row 3). Playwright against the built app and the synthetic stub server.
// Checks, with Hermes and n8n answering: the rail has the same parts in the same order in Chat, Agents and Diary (only the list and the one
// primary action change); no More fold and no Models / Hermes / Scheduled / Assistants / Settings rows; one profile button opens Settings and
// Settings from Agents keeps the Agents rail; ⌘K opens a visible, focused search box in every mode; the engine opens from the Settings window or by its shortcut.
// On a phone (mobile UA, 390 wide): the same palette opens from the Chat menu; the account is in Settings.
// Screenshots at 1440 and 390 when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-one-rail-l38.cjs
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
  await p.screenshot({ path: path.join(SHOTS, `fix-f3-${name}.png`) });
  console.log(`SHOT: fix-f3-${name}.png`);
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

const rail = (p) => p.locator('nav[data-rail-mode]');
/** What a person can read off the rail, part by part: the head, the top (search + primary action), the foot. The list between them is the mode's own. */
const parts = (p) => rail(p).evaluate((nav) => {
  const labels = (el) => [...el.querySelectorAll('button')].map((b) => (b.getAttribute('aria-label') || b.textContent || '').trim()).filter(Boolean);
  const kid = (c) => nav.querySelector(`:scope > .${c}`);
  return {
    kids: [...nav.children].map((c) => c.className.split(' ')[0]),
    head: labels(kid('side-head')),
    top: labels(kid('side-top')),
    foot: labels(kid('side-foot')),
    all: labels(nav),
    mode: nav.getAttribute('data-rail-mode'),
  };
});
const goTo = async (p, base, hash) => { await p.goto(`${base}/ui-v2.html${hash}`); await rail(p).waitFor({ state: 'visible', timeout: 15000 }); await p.waitForTimeout(600); };

const OLD_ROWS = /^(More|Models|Hermes|Scheduled|Assistants|Workspaces|Machines)$/i;

async function desktop(browser, base) {
  const { ctx, p, errors } = await signedInPage(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
  const seen = {};
  for (const [mode, hash] of [['chat', '#/chat'], ['agents', '#/agents'], ['diary', '#/diary']]) {
    await goTo(p, base, hash);
    seen[mode] = await parts(p);
    await shot(p, `rail-${mode}-1440`);
  }
  check(seen.chat.mode === 'chat' && seen.agents.mode === 'agents' && seen.diary.mode === 'diary', 'the rail names its mode: chat, agents, diary');
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  check(same(seen.chat.kids, ['side-head', 'side-top', 'side-scroll', 'side-foot']), `Chat: the rail is head, top, list, foot (${seen.chat.kids.join(' > ')})`);
  check(same(seen.chat.kids, seen.agents.kids) && same(seen.chat.kids, seen.diary.kids), 'the same four parts in the same order in Chat, Agents and Diary');
  check(same(seen.agents.head, seen.diary.head) && seen.agents.head.length === 1 && /Collapse/.test(seen.agents.head[0]), `Agents and Diary: the first row is the name and the collapse button (${seen.agents.head.join(', ')})`);
  check(same(seen.chat.foot, seen.agents.foot) && same(seen.chat.foot, seen.diary.foot), `the foot is identical in every mode (${seen.chat.foot.join(', ')})`);
  check(seen.chat.foot.length === 1 && /^Account/.test(seen.chat.foot[0]), `the foot is the account (${seen.chat.foot.join(', ')})`);
  check(/Search/.test(seen.chat.head[0]) && /Collapse/.test(seen.chat.head[1] || ''), `Chat: the first row is Search, with the collapse button beside it (${seen.chat.head.join(', ')})`);
  check(/New chat/i.test(seen.chat.top[0] || '') && /Everything/i.test(seen.agents.top[0] || ''), `one primary action, named for the mode (${seen.chat.top[0]} / ${seen.agents.top[0]})`);
  for (const mode of ['chat', 'agents', 'diary']) {
    const bad = seen[mode].all.filter((l) => OLD_ROWS.test(l));
    check(bad.length === 0, `${mode}: no More fold and no Models / Hermes / Scheduled / Assistants rows (${bad.join(', ') || 'none'})`);
  }
  check((await p.locator('[data-rail-more], .more-fold').count()) === 0, 'no More fold element anywhere');

  // The engine's light is on Settings in every mode; its drawer opens by the shortcut (and from the Settings window: v2-desktop-shell).
  for (const hash of ['#/chat', '#/agents', '#/diary']) {
    await goTo(p, base, hash);
    check((await p.locator('.slim-menu [data-engine-light]').count()) === 1 && (await p.locator('[data-engine-entry]').count()) === 0, `${hash}: one engine light, on Settings`);
  }
  await p.keyboard.press('Control+Shift+E');
  await p.locator('[data-engine-drawer]').waitFor({ state: 'visible', timeout: 10000 }).catch(() => {});
  check(await p.locator('[data-engine-drawer]').isVisible(), 'the shortcut opens the Engine drawer');
  await p.locator('[data-engine-drawer-close]').click();
  await p.locator('[data-engine-drawer]').waitFor({ state: 'detached', timeout: 5000 }).catch(() => {});

  // ⌘K in every mode.
  for (const hash of ['#/chat', '#/agents', '#/diary']) {
    await goTo(p, base, hash);
    await p.keyboard.press(process.platform === 'darwin' ? 'Meta+k' : 'Control+k');
    const box = p.locator('input[data-palette-input]');
    await box.waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
    const visible = await box.isVisible().catch(() => false);
    const focused = visible && (await box.evaluate((el) => el === document.activeElement));
    check(visible && focused, `${hash}: ⌘K opens a visible, focused search box`);
    await p.waitForTimeout(400);
    const bb = visible ? await box.boundingBox() : null;
    check(!!bb && bb.y >= 0 && bb.y + bb.height <= 900 && bb.x >= 0, `${hash}: the box is on screen, not cut off (${bb ? `${Math.round(bb.x)},${Math.round(bb.y)} ${Math.round(bb.width)}x${Math.round(bb.height)}` : 'none'})`);
    if (hash === '#/agents') { await p.waitForTimeout(400); await shot(p, 'palette-agents-1440'); }
    await p.keyboard.press('Escape');
    await box.waitFor({ state: 'detached', timeout: 3000 }).catch(() => {});
    check((await p.locator('input[data-palette-input]').count()) === 0, `${hash}: Escape closes it`);
  }
  // The Search button in the rail opens the same box.
  await goTo(p, base, '#/chat');
  await p.locator('[data-rail-search]').click();
  const field = p.locator('input[data-palette-input]');
  await field.waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
  check(await field.isVisible(), 'the Search row opens the palette');
  await field.fill('appearance');
  await p.waitForTimeout(500);
  const hits = await p.locator('[data-palette-item]').allInnerTexts();
  check(hits.some((t) => /Settings/.test(t)), `typing finds Settings pages by name (${hits.slice(0, 4).join(' | ').replace(/\n/g, ' ')})`);
  // T2 L3: the page names themselves are found too ("sett" -> Settings, "model" -> Models), not only while the box is empty.
  for (const [q, want] of [['sett', 'Settings'], ['model', 'Models']]) {
    await field.fill(q);
    await p.waitForTimeout(400);
    const labels = await p.locator('[data-palette-item] [data-testid="palette-label"]').allInnerTexts();
    check(labels.map((t) => t.trim()).includes(want), `typing "${q}" lists ${want} (${labels.slice(0, 5).join(' | ')})`);
  }
  await p.keyboard.press('Escape');

  // One profile button opens Settings; Settings from Agents keeps the Agents rail.
  await goTo(p, base, '#/agents');
  check(await p.locator('.slim-menu [data-mode="settings"]').count() === 1 && await rail(p).locator('button', { hasText: /^Settings$/ }).count() === 0, 'one Settings entry, in the slim menu');
  await p.locator('[data-profile-button]').click();
  await p.waitForTimeout(300);
  await shot(p, 'profile-menu-1440');
  const items = await p.locator('[role="menuitem"]').allInnerTexts();
  check(JSON.stringify(items.map((t) => t.trim())) === JSON.stringify(['Settings', 'Sign out']), `the profile menu holds Settings and Sign out (${items.join(' | ')})`);
  await p.getByRole('menuitem', { name: 'Settings' }).click();
  await p.waitForTimeout(700);
  const after = await parts(p);
  check(after.mode === 'agents', `Settings from Agents keeps the Agents rail (rail mode: ${after.mode})`);
  check((await p.locator('.slim-menu [aria-current]').getAttribute('data-mode')) === 'settings', 'and the slim menu marks Settings');
  await shot(p, 'settings-from-agents-1440');
  check(errors.length === 0, `no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

async function phone(browser, base) {
  const { ctx, p, errors } = await signedInPage(browser, base, {
    viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: true, hasTouch: true, colorScheme: 'light',
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
  });
  await p.goto(`${base}/ui-v2.html#/chat`);
  const open = p.locator('main [data-menu-button]');
  await open.waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(500);
  await shot(p, 'chat-390');
  await open.tap();
  const sheet = p.locator('[role="dialog"]');
  await sheet.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(400);
  await shot(p, 'drawer-390');
  check((await sheet.locator('[data-profile-button]').count()) === 0, 'phone: the account is in Settings, not in the menu');
  check((await sheet.locator('button[aria-label="Settings"]').count()) === 0, 'phone: and no Settings control in it either');
  await sheet.locator('button[aria-label="Search chats"]').tap();
  const box = p.locator('input[data-palette-input]');
  await box.waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
  check(await box.isVisible().catch(() => false), 'phone: Search opens the same palette');
  await p.waitForTimeout(400);
  const pb = await box.boundingBox().catch(() => null);
  check(!!pb && pb.y >= 0 && pb.x >= 0 && pb.x + pb.width <= 390, `phone: the box is on screen (${pb ? `${Math.round(pb.x)},${Math.round(pb.y)} ${Math.round(pb.width)}x${Math.round(pb.height)}` : 'none'})`);
  await p.waitForTimeout(400);
  await shot(p, 'palette-390');
  check(errors.length === 0, `phone: no page errors (${errors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const port = takePort(), base = `http://127.0.0.1:${port}`;
  const ws = await startStub(port, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'hermes,n8n' });
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await desktop(browser, base);
    await phone(browser, base);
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
