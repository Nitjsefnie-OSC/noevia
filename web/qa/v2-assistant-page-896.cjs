#!/usr/bin/env node
// Playwright check + screenshots for noevia-rs#896: an Assistant's page loads without "Could not load chats". The stub answers every
// /api/projects/specialist-* route with 404 {"error":"no such project"}, as the real server does for an assistant's hidden backing project
// (sbstndalton/noevia#2446), so the page must make no such request. Light and dark, at 1280x800 and 390x844 (touch).
// web#319: its Settings' toolbox list shows no "Nextcloud" name.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const ASSISTANT = '#/assistants/asst-writer';

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
  console.log(`SHOT: ${name}.png`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  // The stub server's session outlives one browser context, so a later context may open already signed in.
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(500); }
}

async function run(browser, { width, height, scheme, touch }) {
  const tag = `${width}-${scheme}`;
  const ctx = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, ...(touch ? { isMobile: true, hasTouch: true } : {}) });
  const p = await ctx.newPage();
  const pageErrors = [];
  const hidden = [];
  p.on('pageerror', (e) => pageErrors.push(e.message));
  p.on('request', (r) => { const u = new URL(r.url()); if (/^\/api\/projects\/specialist-/.test(u.pathname)) hidden.push(`${r.method()} ${u.pathname}`); });

  await p.goto(`${BASE}/`);
  await signIn(p);
  await p.evaluate((h) => { window.location.hash = h; }, ASSISTANT);
  // Only the loaded Assistant page shows the conversation (the loading state and the error states do not).
  const talk = p.getByRole('list', { name: 'Conversation' });
  await talk.waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('h1', { hasText: 'Writer' }).waitFor({ state: 'visible', timeout: 5000 });
  // Give a chats request (the #896 bug) time to come back and draw its banner before looking.
  await p.waitForTimeout(800);
  check(hidden.length === 0, `${tag}: no request names the hidden project (${hidden.join(', ') || 'none'})`);
  check(await p.getByText('Could not load chats').count() === 0, `${tag}: no "Could not load chats" banner`);
  check(await p.locator('main [role="alert"]').count() === 0, `${tag}: no error alert on the Assistant page`);
  check(await p.locator('textarea[aria-label="Message"]').isVisible(), `${tag}: the message box is there`);
  await shot(p, `assistant-${tag}`);
  // web#319: the settings' toolbox list names built-in boxes from the catalogue ("Files"), never the server's retired "Nextcloud …" label.
  await p.getByRole('button', { name: 'Settings for Writer' }).click();
  const tools = p.locator('[role="dialog"] fieldset', { hasText: 'Tools it may use' });
  await tools.locator('button[role="switch"]').first().waitFor({ state: 'visible', timeout: 10000 });
  const toolText = await tools.innerText();
  check(!/Nextcloud/.test(toolText), `${tag}: the assistant toolbox list has no "Nextcloud" (${toolText.replace(/\s+/g, ' ').slice(0, 160)})`);
  check(await tools.locator('button[role="switch"][aria-label="Files"]').count() === 1, `${tag}: the files box is named "Files"`);
  await tools.scrollIntoViewIfNeeded();
  await shot(p, `assistant-settings-tools-${tag}`);
  await p.keyboard.press('Escape');
  await p.locator('[role="dialog"]').waitFor({ state: 'hidden', timeout: 5000 });
  check(/tidy my notes/.test(await talk.innerText()), `${tag}: the saved conversation is on the page`);
  // #4088: an address naming the conversation opens the assistant, where messages reach it.
  await p.evaluate(() => { window.location.hash = '#/chat/specialist-chat-asst-writer'; });
  await p.waitForFunction(() => window.location.hash === '#/assistants/asst-writer', null, { timeout: 5000 }).then(() => pass(`${tag}: the chat address opens the assistant`), () => fail(`${tag}: the chat address did not open the assistant`));
  check(pageErrors.length === 0, `${tag}: 0 pageerrors (${pageErrors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    for (const scheme of ['light', 'dark']) {
      await run(browser, { width: 1280, height: 800, scheme });
      await run(browser, { width: 390, height: 844, scheme, touch: true });
    }
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-assistant-page-896: all checks passed');
  process.exit(failed ? 1 : 0);
})();
