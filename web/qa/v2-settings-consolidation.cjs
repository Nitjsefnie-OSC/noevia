#!/usr/bin/env node
// Playwright check for Settings consolidation & redesign (PR 1):
// Tests 1440x900 desktop and 390x844 phone against the stub server with QA_AI_PANE=1 QA_CLI_RUNNER=1:
// - Desktop: one sidebar entry per page, Providers first, with the Claude/Gemini/ChatGPT sign-in cards
// - Phone: Accounts & AI with collapsible sub-sections and live one-line status summaries
// - Top search ("claude", "sign in", "backups")
// - Every older address opens the page that holds what it named
// - Non-admin member cannot see admin-only sections even via legacy hashes
// - Ai.tsx shows live sign-in status summary card linking to #/settings/accounts-ai (no duplicate sign-in rows)
// - Phone 390px: 6-group home list with >= 44px touch targets -> detail view with Back button, zero overflow
// - A settings address is never read as a chat id (web#332); a real chat address still loads its own history
// - The panes inside the groups: per-row reset, "/" search, General, Chat, Keybindings, About, Archive, Environments, Agent
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const SIZES = {
  desktop: { viewport: { width: 1440, height: 900 } },
  phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
};

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const freePort = () =>
  new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1', QA_AGENT: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* waiting */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (process.env.QA_SHOTS_STDOUT === '1') {
    const buf = await p.screenshot({ fullPage: false });
    console.log(`SHOT_B64 ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function signIn(p, user = 'qa-v2') {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(800);
  }
}

async function openAt(browser, base, size, hash, user = 'qa-v2') {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: 'dark' });
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${base}/#/chat`);
  await signIn(p, user);
  await p.goto(`${base}/${hash}`);
  await p.waitForTimeout(800);
  return { ctx, p, errors };
}

(async () => {
  const { child, base } = await startStub();
  const executablePath = process.env.QA_CHROME_PATH || undefined;
  const browser = await chromium.launch({ executablePath });
  try {
    // 1. Desktop 1440x900: Settings opens on Providers, with every page in the sidebar
    {
      const { ctx, p, errors } = await openAt(browser, base, 'desktop', '#/settings');
      await p.locator('[data-settings-page]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      const pageCount = await p.locator('[data-settings-page-btn]').count();
      const headings = await p.locator('[data-settings-group-btn]').count();
      check(pageCount === 3 && headings === 6, `desktop 1440: six groups, the open one with its pages (${pageCount} pages, ${headings} groups)`);
      const h1 = (await p.locator('[data-settings-page] h1').innerText()).trim();
      check(h1 === 'Providers', `desktop 1440: default landing page is Providers (${h1})`);
      // S4b: the page is a list with one account's card beside it, so each subscription is opened from its row.
      await p.locator('[data-pm-row="cli:claude"]').waitFor({ timeout: 15000 });
      const listed = await p.locator('[data-pm-row^="cli:"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-pm-row').slice(4)));
      check(JSON.stringify(listed) === JSON.stringify(['claude', 'agy', 'codex', 'freebuff']), `desktop 1440: all 3 subscriptions (Claude, Gemini, ChatGPT) listed, then Freebuff (${listed.join(',')})`);
      const cardIds = [], marks = [];
      let agyHasSignOut = -1;
      for (const cli of ['claude', 'agy', 'codex']) {
        await p.locator(`[data-pm-row="cli:${cli}"] button`).first().click();
        await p.locator(`[data-cli-card="${cli}"]`).waitFor({ timeout: 5000 });
        cardIds.push(...await p.locator('[data-cli-card]').evaluateAll((els) => els.map((e) => e.getAttribute('data-cli-card'))));
        marks.push((await p.locator(`[data-pm-row="cli:${cli}"] [data-cli-mark]`).textContent()).trim());
        if (cli === 'agy') agyHasSignOut = await p.locator('[data-cli-card="agy"] [data-cli-signout]').count();
      }
      check(JSON.stringify(cardIds) === JSON.stringify(['claude', 'agy', 'codex']), `desktop 1440: each row opens its own subscription card (${cardIds.join(',')})`);
      check(JSON.stringify(marks) === JSON.stringify(['C', 'G', 'GPT']), `desktop 1440: distinct provider marks (${marks.join(',')})`);
      check(agyHasSignOut === 0, 'desktop 1440: Gemini unknown state hides Sign out (#4200)');
      await p.locator('[data-pm-row="cli:freebuff"] button').first().click();
      const otherToolsVisible = await p.locator('[data-cli-other-tools] [data-cli-row="freebuff"]').isVisible();
      check(otherToolsVisible, 'desktop 1440: Freebuff under its own quiet Other tools card');
      await p.locator('[data-pm-row="cli:claude"] button').first().click();
      const searchVisible = await p.locator('[data-settings-search]').isVisible();
      check(searchVisible, 'desktop 1440: top search bar is visible');
      check((await overflow(p)) <= 1, `desktop 1440: zero horizontal overflow (${await overflow(p)})`);
      await shot(p, 'settings-desktop-1440-providers');

      // Search "claude" keeps Providers in the list
      await p.locator('[data-settings-search]').fill('claude');
      await p.waitForTimeout(250);
      check(await p.locator('[data-settings-page-btn="providers"]').isVisible(), 'desktop 1440: search "claude" finds Providers');
      await p.locator('[data-settings-search]').fill('');

      // The local engine has a page of its own
      await p.locator('[data-settings-page-btn="engine"]').click();
      await p.waitForTimeout(600);
      check(await p.locator('[data-settings-section="engine"]').first().isVisible(), 'desktop 1440: Engine is one click in the sidebar');
      await shot(p, 'settings-desktop-1440-engine');

      await p.goto(`${base}/#/settings/account`);
      await p.waitForTimeout(600);
      const hashAfter = await p.evaluate(() => window.location.hash);
      check(hashAfter === '#/settings/account', `desktop 1440: #/settings/account keeps its address (${hashAfter})`);
      check(await p.locator('[data-settings-section="account"]').first().isVisible(), 'desktop 1440: #/settings/account opens the Account page');

      // Older group#section addresses are rewritten to the page, and the app shell behind the dialog does not move
      const shellShift = (sel) => p.evaluate((s) => {
        let sum = window.scrollY;
        for (let n = document.querySelector(s)?.parentElement; n; n = n.parentElement) {
          if (!/(auto|scroll)/.test(getComputedStyle(n).overflowY)) sum += n.scrollTop;
        }
        return Math.round(sum);
      }, sel);
      for (const [from, page] of [['accounts-ai#engine', 'engine'], ['appearance#layout', 'layout']]) {
        await p.goto(`${base}/#/settings/system`);
        await p.waitForTimeout(400);
        await p.goto(`${base}/#/settings/${from}`);
        await p.waitForTimeout(1500);
        const at = await p.evaluate(() => window.location.hash);
        check(at === `#/settings/${page}`, `desktop 1440: ${from} opens the ${page} page (${at})`);
        check((await shellShift(`[data-settings-section="${page}"]`)) === 0, `desktop 1440: ${from} leaves the app shell in place`);
        await shot(p, `settings-desktop-1440-deeplink-${page}`);
      }

      // Every old address, loaded cold, ends up with its own section at the top of the pane (or as high as the pane can go)
      const legacy = ['providers', 'engine', 'integrations', 'service-tokens', 'account', 'general', 'assistant', 'memory', 'keybindings',
        'agent', 'environments', 'layout', 'mods', 'privacy', 'your-data', 'archive', 'backups', 'devices', 'members', 'web-address', 'about'];
      const missed = [];
      const history = [];
      p.on('request', (r) => {
        const at = new URL(r.url()).pathname;
        if (/^\/api\/chats\/[^/]+\/history$/.test(at)) history.push(at);
      });
      // The chat that was open before is allowed to load; a settings page name is not a chat.
      const pageAsChat = () => history.filter((h) => legacy.some((s) => h === `/api/chats/${s}/history`));
      for (const slug of legacy) {
        await p.goto('about:blank');
        await p.goto(`${base}/#/settings/${slug}`);
        await p.waitForTimeout(2500);
        const at = await p.evaluate((s) => {
          const el = document.querySelector(`[data-settings-section="${s}"]`);
          if (!el) return null;
          let pane = el.parentElement;
          while (pane && !/(auto|scroll)/.test(getComputedStyle(pane).overflowY)) pane = pane.parentElement;
          let shift = window.scrollY;
          for (let n = el.parentElement; n; n = n.parentElement) if (!/(auto|scroll)/.test(getComputedStyle(n).overflowY)) shift += n.scrollTop;
          const box = (pane ?? document.documentElement).getBoundingClientRect();
          return {
            off: Math.round(el.getBoundingClientRect().top - box.top),
            atEnd: !!pane && pane.scrollHeight - pane.clientHeight - pane.scrollTop <= 2,
            height: Math.round(box.height),
            shift: Math.round(shift),
          };
        }, slug);
        // A page of its own: it starts right under its heading, with nothing scrolled away.
        const landed = at && at.shift === 0 && at.off >= 0 && at.off < 240;
        if (!landed) missed.push(`${slug}:${JSON.stringify(at)}`);
      }
      check(missed.length === 0, `desktop 1440: all ${legacy.length} page addresses open their page (${missed.join(' ') || 'none missed'})`);
      check(pageAsChat().length === 0, `desktop 1440: no old address is read as a chat id (${pageAsChat().join(', ') || 'none'})`);
      const chatId = await p.evaluate(async () => {
        const ws = await (await fetch('/api/workspace')).json();
        const chats = [...(ws.freeChats || []), ...(ws.projects || []).flatMap((x) => x.chats || [])];
        return chats.find((c) => !c.archived)?.id ?? null;
      });
      await p.goto('about:blank');
      history.length = 0;
      await p.goto(`${base}/#/chat/${chatId}`);
      await p.waitForTimeout(2000);
      check(chatId !== null && history.includes(`/api/chats/${chatId}/history`), `desktop 1440: a real chat address loads its own history (${history.join(', ') || 'none'})`);

      // Check Ai.tsx live-status link card (no duplicates)
      await p.goto(`${base}/#/ai`);
      await p.waitForTimeout(800);
      check(await p.locator('[data-ai-accounts-link]').isVisible(), 'desktop 1440: Ai.tsx shows live sign-in status link card');
      check((await p.locator('[data-cli-row]').count()) === 0, 'desktop 1440: Ai.tsx has zero duplicate CLI sign-in rows');
      check(errors.length === 0, `desktop 1440: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // 2. Phone 390x844: 6-group home list with >= 44px touch targets -> Accounts & AI detail view
    {
      const { ctx, p, errors } = await openAt(browser, base, 'phone', '#/settings');
      await p.locator('[data-settings-page] nav.snav-list').waitFor({ state: 'visible', timeout: 15000 });
      const groupBtns = p.locator('[data-settings-group-btn]');
      const count = await groupBtns.count();
      check(count === 6, `phone 390: 6 consolidated group rows (${count})`);
      const minHeight = await p.evaluate(() =>
        Math.min(...[...document.querySelectorAll('[data-settings-group-btn]')].map((el) => el.getBoundingClientRect().height)),
      );
      check(minHeight >= 44, `phone 390: every group row >= 44px tall (min=${Math.round(minHeight)}px)`);
      check((await overflow(p)) <= 1, `phone 390 home: zero horizontal overflow (${await overflow(p)})`);
      const cut = await p.evaluate(() => [...document.querySelectorAll('[data-settings-group-btn] [data-settings-sub], [data-settings-group-btn] [data-settings-value]')].filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.textContent));
      check(cut.length === 0, `phone 390: every group's line and value can be read in full (${cut.join('; ')})`);
      await shot(p, 'settings-phone-390-home');

      await p.locator('[data-settings-group-btn="accounts-ai"]').click();
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      check(await p.locator('[data-settings-back]').isVisible(), 'phone 390 detail: Back button visible');
      check((await overflow(p)) <= 1, `phone 390 detail: zero horizontal overflow (${await overflow(p)})`);
      await shot(p, 'settings-phone-390-accounts-ai');
      await p.goto(`${base}/#/settings/appearance#layout`);
      await p.waitForTimeout(1500);
      const phoneJump = await p.evaluate(() => {
        const el = document.querySelector('[data-settings-section="layout"]');
        let shift = window.scrollY;
        for (let n = el?.parentElement; n; n = n.parentElement) {
          if (!/(auto|scroll)/.test(getComputedStyle(n).overflowY)) shift += n.scrollTop;
        }
        return { top: el ? Math.round(el.getBoundingClientRect().top) : null, shift: Math.round(shift) };
      });
      check(phoneJump.top !== null && phoneJump.top >= 0 && phoneJump.top < 420, `phone 390: appearance#layout is scrolled into view (top=${phoneJump.top})`);
      check(phoneJump.shift === 0, `phone 390: appearance#layout leaves the app shell in place (shift=${phoneJump.shift})`);
      await shot(p, 'settings-phone-390-deeplink-layout');
      check(errors.length === 0, `phone 390: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // 3. Non-admin member: log out admin stub session first, then verify legacy admin hashes hide admin content
    {
      await fetch(base + '/api/auth/logout', { method: 'POST' });
      const { ctx, p, errors } = await openAt(browser, base, 'desktop', '#/settings/service-tokens', 'qa-member');
      await p.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 15000 });
      check((await p.locator('[data-settings-section="service-tokens"]').count()) === 0, 'member: service-tokens section is hidden');
      await p.goto(`${base}/#/settings/members`);
      await p.waitForTimeout(600);
      check((await p.locator('[data-settings-section="members"]').count()) === 0, 'member: members section is hidden');
      await p.goto(`${base}/#/settings/agents-automation#environments`);
      await p.locator('[data-env-adminonly]').waitFor({ state: 'visible', timeout: 15000 });
      check(true, 'member: the machines are said to be for administrators');
      check(errors.length === 0, `member: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // 4. The panes inside the groups
    for (const size of ['desktop', 'phone']) {
      const at = `${size} panes`;
      await fetch(base + '/api/auth/logout', { method: 'POST' });
      const { ctx, p, errors } = await openAt(browser, base, size, '#/settings/appearance#appearance');
      const go = async (hash, sel) => {
        await p.goto(`${base}/${hash}`);
        await p.locator(sel).first().waitFor({ state: 'visible', timeout: 15000 });
        check((await overflow(p)) <= 1, `${at}: ${hash} has no sideways scroll`);
      };

      await go('#/settings/appearance#appearance', '[data-settings-section="appearance"]');
      check((await p.locator('[data-settings-page] [data-restore-defaults]').count()) >= 1, `${at}: Restore defaults is offered`);
      await go('#/settings/general', '[data-general-pane]'); // reduce motion stands there and nowhere else
      const motion = p.locator('[data-general-pane]').getByRole('switch', { name: /motion/i }).first();
      await motion.click();
      check((await p.locator('[data-setting-reset]').count()) === 1, `${at}: a changed row shows its reset icon`);
      await p.locator('[data-setting-reset]').first().click();
      check((await p.locator('[data-setting-reset]').count()) === 0 && (await motion.getAttribute('aria-checked')) === 'false', `${at}: the reset icon puts the row back and goes away`);
      if (size === 'desktop') {
        await p.locator('[data-settings-page] h1').click();
        await p.keyboard.press('/');
        check(await p.evaluate(() => document.activeElement?.hasAttribute('data-settings-search') === true), `${at}: "/" focuses the search`);
        await p.locator('[data-settings-search]:visible').first().fill('');
      }

      await go('#/settings/chat-assistant#general', '[data-general-pane]');
      check((await p.locator('[data-general-pane] select').count()) === 1 && (await p.locator('[data-general-pane] [data-restore-defaults]').count()) === 1, `${at}: General has the language, notifications and Restore defaults`);

      await go('#/settings/chat-assistant#chat', '[data-general-pane]');
      await p.locator('[data-general-pane] [role=radio]').nth(1).click();
      await p.waitForTimeout(1200);
      check((await p.locator('[data-general-pane] [data-setting-reset]').count()) >= 1, `${at}: a changed send key shows its reset icon`);
      await p.locator('[data-general-pane] [data-setting-reset]').first().click();
      await p.waitForTimeout(1200);
      check((await p.locator('[data-general-pane] [role=radio]').first().getAttribute('aria-checked')) === 'true', `${at}: the reset icon puts the send key back to Enter`);

      await go('#/settings/chat-assistant#keybindings', '[data-keybindings-pane]');
      const keys = await p.locator('[data-keys]').allInnerTexts();
      check(keys.includes('Enter') && keys.includes('Esc') && keys.includes('/'), `${at}: Keybindings lists Enter, Esc and / (${keys.join(' ')})`);

      await go('#/settings/system#about', '[data-about-pane]');
      const licence = (await p.locator('[data-about-pane]').textContent()) || '';
      check((await p.locator('[data-notices] li').count()) >= 5 && /T3 Tools Inc\./.test(licence), `${at}: About lists the notices and keeps the T3 Code MIT notice`);

      await go('#/settings/privacy-data#archive', '[data-settings-section="archive"]');
      const archive = p.locator('[data-settings-section="archive"]').first();
      const archived = archive.locator('li');
      await p.waitForTimeout(1500);
      const before = await archived.count();
      // Both sizes share one stub, so the first may have restored the only archived chat: then the list has to say it is empty.
      if (before > 0) {
        await archived.first().getByRole('button', { name: /restore/i }).click();
        await p.waitForTimeout(1500);
        check((await archived.count()) === before - 1, `${at}: Restore takes a chat out of the archive list (from ${before})`);
      } else check(/No archived chats/.test(await archive.innerText()), `${at}: an empty archive says so`);

      await go('#/settings/agents-automation#environments', '[data-environments-pane]');
      await p.locator('[data-env-machine]:visible').first().waitFor({ state: 'visible', timeout: 15000 });
      const states = await p.locator('[data-env-machine]').evaluateAll((els) => els.filter((x) => x.getBoundingClientRect().width > 0).map((x) => x.getAttribute('data-env-state')));
      check(states.length >= 2 && states.every((x) => x === 'online'), `${at}: machines show their online state (${states.join(',')})`);
      check((await p.locator('[data-env-map]').isVisible()) === (size === 'desktop'), `${at}: the map is drawn on a wide screen only`);

      await go('#/settings/agents-automation#agent', '[data-agent-pane]');
      await p.locator('[data-agent-state]').waitFor({ state: 'visible', timeout: 15000 });
      check((await p.locator('[data-agent-state]').getAttribute('data-agent-state')) === 'idle', `${at}: Agent shows the loop state`);
      check((await p.locator('[data-agent-counts] > *').count()) === 6 && (await p.locator('[data-agent-recent] li').count()) === 3, `${at}: Agent shows its counts and recent actions`);

      check(errors.length === 0, `${at}: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  if (failed > 0) {
    console.error(`FAILED: ${failed} check(s)`);
    process.exit(1);
  }
  console.log('ALL PLAYWRIGHT CHECKS PASSED');
})();
