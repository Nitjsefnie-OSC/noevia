#!/usr/bin/env node
// Browser check: the workspace switcher (Noevia | Hermes | n8n) at the top of the shell, desktop and phone, light and dark, against the stub's synthetic
// same-origin apps (/app/hermes/, /app/n8n/). A tab shows only while its subpath answers; with none up the shell has no strip; an app opens inside the shell
// at #/workspace/<app>; Alt+1/2/3 switches; an app that stops answering sends the person back to chat. No page, tab or link ever carries a raw port.
// Also walks every surface with no apps and the "unfinished features" switch off, and asserts none shows sample data or a Preview note.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const SIZES = { desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env) {
  PORT = await freePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function open(browser, size, scheme, hash = '#/chat') {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme });
  const p = await ctx.newPage();
  const seen = { errors: [], urls: [] };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  p.on('request', (r) => seen.urls.push(r.url()));
  await p.goto(BASE + '/#/chat'); // sign in on the chat page; a deep link has no message box to wait for
  await p.waitForTimeout(600);
  await signIn(p);
  if (hash !== '#/chat') await p.goto(BASE + '/' + hash);
  await p.waitForTimeout(800);
  return { ctx, p, seen };
}

const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
const hashOf = (p) => p.evaluate(() => window.location.hash);
const tabs = (p) => p.locator('[data-workspace]').evaluateAll((els) => els.map((e) => e.getAttribute('data-workspace')));
const noPorts = (seen) => !seen.urls.some((u) => /:(18000|11434|18001|5678)\b/.test(u));
const frameText = (p) => p.frameLocator('[data-workspace-frame]').locator('h1').innerText({ timeout: 15000 }).catch(() => '');

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });

    // 1. No app is served: no strip at all, and no surface shows sample data.
    server = await startStub({});
    {
      const { ctx, p, seen } = await open(browser, 'desktop', 'light');
      check(await p.locator('[data-workspace-bar]').count() === 0, 'no app up: the shell has no workspace strip');
      check(await p.locator('textarea').count() === 1, 'no app up: the chat page is as it was');
      for (const surface of ['chat', 'agents', 'projects', 'diary', 'engine', 'spaces', 'assistants', 'ai']) {
        await p.goto(`${BASE}/#/${surface}`);
        await p.waitForTimeout(900);
        const preview = await p.locator('[role="note"]').allInnerTexts();
        const body = await p.locator('body').innerText();
        check(!preview.some((t) => /^\s*Preview\b/.test(t)) && !/\bSample\b/.test(body), `no app up: #/${surface} shows no Preview note or Sample badge (${preview.join(' | ') || 'no notes'})`);
      }
      check(seen.errors.length === 0, `no app up: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await ctx.close();
    }
    await stopStub(server);

    // 2. Both apps served: three tabs, switching, shortcuts, the frame, phone and dark.
    server = await startStub({ QA_WORKSPACES: 'hermes,n8n' });
    for (const size of ['desktop', 'phone']) {
      for (const scheme of ['light', 'dark']) {
        const at = `${size} ${scheme}`;
        const { ctx, p, seen } = await open(browser, size, scheme, '#/diary');
        if (size === 'phone') {
          // L38 PR 4: on a phone the workspace row is in More (no strip at the top); an app opens from its row.
          await p.locator('nav[data-phone-tabs]').waitFor({ state: 'visible', timeout: 20000 });
          check(await p.locator('[data-workspace-bar]').count() === 0, `${at}: no workspace strip at the top`);
          await p.locator('button[data-phone-tab="more"]').tap();
          await p.locator('[data-more-workspaces]').waitFor({ state: 'visible', timeout: 15000 });
          const rows = await p.locator('[data-more-workspace]').evaluateAll((els) => els.map((e) => e.getAttribute('data-more-workspace')));
          check(JSON.stringify(rows) === JSON.stringify(['noevia', 'hermes', 'n8n']), `${at}: More lists Noevia, Hermes, n8n (${rows.join(', ')})`);
          await shot(p, `switcher-${size}-${scheme}-more`);
          await p.locator('[data-more-workspace="hermes"]').tap();
          await p.locator('[data-workspace-frame="hermes"]').waitFor({ state: 'visible', timeout: 15000 });
          check(await hashOf(p) === '#/workspace/hermes', `${at}: Hermes opens at #/workspace/hermes (${await hashOf(p)})`);
          check(/Synthetic hermes workspace/.test(await frameText(p)), `${at}: the Hermes page is shown inside the shell`);
          check(await overflow(p) <= 0, `${at}: no sideways scroll (${await overflow(p)})`);
          await shot(p, `switcher-${size}-${scheme}-hermes`);
          await ctx.close();
          continue;
        }
        await p.locator('[data-workspace-bar]').waitFor({ state: 'visible', timeout: 20000 });
        check(JSON.stringify(await tabs(p)) === JSON.stringify(['noevia', 'hermes', 'n8n']), `${at}: tabs read Noevia, Hermes, n8n (${(await tabs(p)).join(', ')})`);
        check((await p.locator('[data-workspace="noevia"]').getAttribute('aria-current')) === 'page', `${at}: Noevia is the active tab`);
        check(await p.locator('[data-workspace-new-tab]').count() === 0, `${at}: Noevia has no "open in a new tab"`);
        await shot(p, `switcher-${size}-${scheme}-noevia`);

        await (size === 'phone' ? p.locator('[data-workspace="hermes"]').tap() : p.locator('[data-workspace="hermes"]').click());
        await p.locator('[data-workspace-frame="hermes"]').waitFor({ state: 'visible', timeout: 15000 });
        check(await hashOf(p) === '#/workspace/hermes', `${at}: Hermes opens at #/workspace/hermes (${await hashOf(p)})`);
        check((await p.locator('[data-workspace="hermes"]').getAttribute('aria-current')) === 'page', `${at}: Hermes is the active tab`);
        check(/Synthetic hermes workspace/.test(await frameText(p)), `${at}: the Hermes page is shown inside the shell`);
        const box = await p.locator('[data-workspace-frame]').boundingBox();
        check(!!box && box.height > 300 && box.width > 300, `${at}: the app fills the page (${box && Math.round(box.width)}x${box && Math.round(box.height)})`);
        const link = await p.locator('[data-workspace-new-tab]').getAttribute('href');
        check(link === '/app/hermes/', `${at}: "open in a new tab" points at /app/hermes/ (${link})`);
        check(await p.getByRole('navigation', { name: 'Workspaces' }).count() === 1, `${at}: the strip is a labelled navigation`);
        check(await overflow(p) <= 0, `${at}: no sideways scroll (${await overflow(p)})`);
        await shot(p, `switcher-${size}-${scheme}-hermes`);

        if (size === 'desktop') {
          await p.keyboard.press('Alt+3');
          await p.locator('[data-workspace-frame="n8n"]').waitFor({ state: 'visible', timeout: 15000 });
          check(await hashOf(p) === '#/workspace/n8n' && /Synthetic n8n workspace/.test(await frameText(p)), `${at}: Alt+3 opens n8n`);
          await p.keyboard.press('Alt+1');
          await p.waitForTimeout(500);
          check(await hashOf(p) === '#/diary' && await p.locator('[data-workspace-frame]').count() === 0, `${at}: Alt+1 goes back to the page that was open (${await hashOf(p)})`);
          await p.keyboard.press('Alt+2');
          await p.locator('[data-workspace-frame="hermes"]').waitFor({ state: 'visible', timeout: 15000 });
          check(await hashOf(p) === '#/workspace/hermes', `${at}: Alt+2 opens Hermes`);
          check(await p.locator('[data-workspace="hermes"]').getAttribute('aria-current') === 'page' && await p.locator('nav [aria-current="page"]').count() === 1, `${at}: with an app open nothing in Noevia's own navigation is marked current`);
          // Focus inside the app: the shortcut still works from there.
          await p.frameLocator('[data-workspace-frame]').locator('h1').click();
          await p.keyboard.press('Alt+1');
          await p.waitForTimeout(500);
          check(await hashOf(p) === '#/diary', `${at}: Alt+1 works with focus inside the app (${await hashOf(p)})`);
          await p.keyboard.press('Alt+2');
          await p.locator('[data-workspace-frame="hermes"]').waitFor({ state: 'visible', timeout: 15000 });
          await p.locator('[data-workspace="noevia"]').click();
          await p.waitForTimeout(500);
          check(await hashOf(p) === '#/diary', `${at}: the Noevia tab returns to the page that was open (${await hashOf(p)})`);
          // A tab gets keyboard focus and a visible ring.
          await p.locator('[data-workspace="noevia"]').focus();
          await p.keyboard.press('Tab');
          const ring = await p.evaluate(() => { const el = document.activeElement; return el && el.getAttribute('data-workspace') === 'hermes' ? getComputedStyle(el).boxShadow : 'not on the Hermes tab'; });
          check(ring && ring !== 'none' && ring !== 'not on the Hermes tab', `${at}: a tab reached by keyboard shows a focus ring (${String(ring).slice(0, 40)})`);
        } else {
          check(await p.locator('nav[aria-label="Main"], nav').count() >= 2, `${at}: the bottom tab bar is still there`);
          await p.locator('nav:not([aria-label="Workspaces"]) button').first().tap();
          await p.waitForTimeout(500);
          check(await p.locator('[data-workspace-frame]').count() === 0 && !(await hashOf(p)).startsWith('#/workspace'), `${at}: a bottom tab leaves the app (${await hashOf(p)})`);
          const tapH = await p.locator('[data-workspace="n8n"]').evaluate((e) => e.getBoundingClientRect().height);
          check(tapH >= 40, `${at}: tabs are touch-sized (${Math.round(tapH)} px)`);
        }
        check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join(' | ') || 'none'})`);
        check(noPorts(seen), `${at}: no request or link to a raw port`);
        await ctx.close();
      }
    }

    // 3. An app that stops answering while it is open: back to chat with the reason, and its tab goes.
    {
      const { ctx, p, seen } = await open(browser, 'desktop', 'light', '#/workspace/hermes');
      await p.locator('[data-workspace-frame="hermes"]').waitFor({ state: 'visible', timeout: 20000 });
      check(/Synthetic hermes workspace/.test(await frameText(p)), 'deep link: #/workspace/hermes opens the app straight away');
      await fetch(`${BASE}/api/qa-workspaces`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ down: ['hermes'] }) });
      await p.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      await p.waitForFunction(() => window.location.hash === '#/chat', null, { timeout: 15000 }).catch(() => {});
      check(await hashOf(p) === '#/chat', `app stops answering: back on chat (${await hashOf(p)})`);
      check(/Hermes is not available right now/.test(await p.locator('[role="status"]').first().innerText().catch(() => '')), 'app stops answering: it says why');
      check(JSON.stringify(await tabs(p)) === JSON.stringify(['noevia', 'n8n']), `app stops answering: only Noevia and n8n are left (${(await tabs(p)).join(', ')})`);
      await shot(p, 'switcher-desktop-light-hermes-gone');
      check(seen.errors.length === 0, `app stops answering: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await ctx.close();
    }
    await stopStub(server);

    // 4. Only n8n served; an unknown or unserved deep link falls back to chat.
    server = await startStub({ QA_WORKSPACES: 'n8n' });
    {
      const { ctx, p } = await open(browser, 'desktop', 'dark');
      await p.locator('[data-workspace-bar]').waitFor({ state: 'visible', timeout: 20000 });
      check(JSON.stringify(await tabs(p)) === JSON.stringify(['noevia', 'n8n']), `only n8n served: Hermes has no tab (${(await tabs(p)).join(', ')})`);
      await p.goto(`${BASE}/#/workspace/hermes`);
      await p.waitForFunction(() => window.location.hash === '#/chat', null, { timeout: 15000 }).catch(() => {});
      check(await hashOf(p) === '#/chat', `a deep link to an app that is not served lands on chat (${await hashOf(p)})`);
      await p.goto(`${BASE}/#/workspace/vault`);
      await p.waitForFunction(() => window.location.hash === '#/chat', null, { timeout: 15000 }).catch(() => {});
      check(await hashOf(p) === '#/chat', `an unknown workspace name lands on chat (${await hashOf(p)})`);
      await shot(p, 'switcher-desktop-dark-n8n-only');
      await ctx.close();
    }
    await stopStub(server);
    server = null;
  } catch (e) {
    check(false, `playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    if (server) server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2 workspace switcher: all checks passed');
  process.exit(failed ? 1 : 0);
})();
