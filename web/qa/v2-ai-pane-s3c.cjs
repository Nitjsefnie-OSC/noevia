#!/usr/bin/env node
// Playwright verification + screenshots for the S3c AI pane (plan 2026-12-02-single-pane-models-providers §2, §6.7): provider detail for the
// engine and for a cloud provider, Test connection, auto-save with undo, the member's read-only view and the chat/helper model groups, in light
// and dark at 1280, 768 (the list|detail breakpoint) and 390 px. Runs against the stub with QA_AI_PANE=1. Every wait targets an element that
// only appears after the state change it checks.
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

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

function startStub(port) {
  return spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1' }, stdio: 'ignore' });
}
async function waitUp(base) {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
async function signIn(p, base, user) {
  await p.goto(`${base}/ui-v2.html#/chat`);
  // The stub keeps one session per process: a second browser context for the same account is already signed in.
  const form = p.locator('input[autocomplete^="username"], button:has-text("Use a password instead")');
  try { await form.first().waitFor({ timeout: 4000 }); } catch { return; }
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForSelector('[data-rail], nav, main', { timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}
async function openAi(p, base) {
  await p.goto(`${base}/ui-v2.html#/ai`);
  await p.waitForSelector('[data-provider-detail] [data-provider-title]', { timeout: 15000 });
}

async function adminRun(browser, base) {
  for (const scheme of ['light', 'dark']) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: scheme });
    const p = await ctx.newPage();
    await signIn(p, base, 'qa-v2');
    await openAi(p, base);

    const sentence = (await p.locator('[data-scope-sentence]').innerText()).replace(/\s+/g, ' ').trim();
    check(sentence === 'Applying settings for All projects on MODELHOST', `${scheme}: scope sentence names MODELHOST (${sentence})`);
    check((await p.locator('[data-device-tab]').allInnerTexts()).join(',') === 'MODELHOST,Apphost', `${scheme}: device tabs MODELHOST, Apphost`);
    const listBox = await p.locator('.ai-providers-list').boundingBox();
    check(listBox && Math.abs(listBox.width - 232) <= 2, `${scheme}: provider list is 14.5rem wide at 1280 (${listBox && listBox.width})`);
    check(await p.locator('[data-provider-advisory]').isVisible(), `${scheme}: engine advisory shown`);
    check((await p.locator('[data-provider-model="Synthetic-Broken-8B"]').innerText()).includes('Failed to load'), `${scheme}: failed chat model says Failed to load`);
    await shot(p, `s3c-engine-detail-1280-${scheme}`);
    await p.locator('[data-models-helpers-toggle]').click();
    await p.waitForSelector('[data-models-group="helpers"] [data-provider-model="dspark-Synthetic-Chat-26B"]');
    check((await p.locator('[data-models-group="helpers"]').innerText()).includes('Speeds up Synthetic-Chat-26B'), `${scheme}: drafter badge names its target`);
    await p.locator('[data-models-group="helpers"]').scrollIntoViewIfNeeded();
    await shot(p, `s3c-engine-helpers-1280-${scheme}`);

    if (scheme === 'light') {
      // Auto-save + undo on the LAN engine.
      await p.locator('[data-provider-row="qa-prov-lan"]').click();
      await p.waitForSelector('[data-provider-field="label"]');
      await p.locator('[data-provider-field="label"]').fill('QA garage engine');
      await p.locator('[data-provider-field="label"]').press('Enter');
      await p.waitForSelector('[data-undo-toast]');
      await p.waitForSelector('[data-provider-row="qa-prov-lan"]:has-text("QA garage engine")');
      pass('display name auto-saved and the list shows it');
      await shot(p, 's3c-autosave-undo-1280-light');
      await p.locator('[data-undo]').click();
      await p.waitForSelector('[data-provider-row="qa-prov-lan"]:has-text("QA LAN engine")');
      pass('undo restored the old name');

      // Test connection: ok, then an unreachable address.
      await p.locator('[data-provider-test]').click();
      await p.waitForSelector('[data-provider-test-result="ok"]');
      check((await p.locator('[data-provider-test-result]').innerText()) === 'Connected. 1 model found.', 'test connection reports the model count');
      await p.locator('[data-provider-field="baseUrl"]').fill('http://unreachable.lan:8888/v1');
      await p.locator('[data-provider-test]').click();
      await p.waitForSelector('[data-provider-test-result="error"]');
      pass('test connection shows the failure');
      await shot(p, 's3c-test-connection-1280-light');
      await p.locator('[data-provider-field="baseUrl"]').press('Escape');
    }

    // Cloud provider under the web host's tab.
    await p.locator('[data-device-tab="Apphost"]').click();
    await p.waitForSelector('[data-scope-machine]:has-text("Apphost")');
    await p.waitForSelector('[data-provider-title]:has-text("QA OpenAI")');
    check((await p.locator('[data-provider-machine]').innerText()) === 'Apphost', `${scheme}: cloud provider runs on Apphost`);
    check(await p.locator('[data-provider-field="apiKey"]').getAttribute('type') === 'password', `${scheme}: key field is write-only`);
    check(!(await p.locator('body').innerText()).match(/This machine|This server/), `${scheme}: never "This machine"`);
    await shot(p, `s3c-cloud-detail-1280-${scheme}`);

    for (const [w, h] of [[768, 1000], [390, 844]]) {
      await p.setViewportSize({ width: w, height: h });
      await p.locator('[data-device-tab="MODELHOST"]').click();
      await p.waitForSelector('[data-scope-machine]:has-text("MODELHOST")');
      const list = await p.locator('.ai-providers-list').boundingBox();
      const detail = await p.locator('[data-provider-detail]').boundingBox();
      const side = list && detail && detail.x > list.x + 100;
      if (w === 390) check(!side, `${scheme} 390: list and detail are stacked`);
      else console.log(`INFO: ${scheme} 768: list|detail ${side ? 'side by side' : 'stacked'} (container query at 48rem)`);
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 0, `${scheme} ${w}: no horizontal page scroll (${overflow})`);
      await shot(p, `s3c-providers-${w}-${scheme}`);
    }
    await ctx.close();
  }
}

async function memberRun(browser, base) {
  for (const scheme of ['light', 'dark']) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: scheme });
    const p = await ctx.newPage();
    await signIn(p, base, 'qa-member');
    await openAi(p, base);
    await p.waitForSelector('[data-provider-limited]');
    check(await p.locator('[data-provider-field], [data-provider-delete], [data-provider-toggle], [data-add-provider-btn], [data-discover-btn]').count() === 0, `${scheme}: member sees no edit controls`);
    // web#315: the default and shared rows come without an address or masked key (rs#946); every row still lists and opens.
    for (const [id, label] of [['qa-prov-default', 'Local engine'], ['qa-prov-shared', 'House service']]) {
      const row = p.locator(`[data-provider-row="${id}"]`);
      check(await row.count() === 1, `${scheme}: member lists ${label} without its address`);
      if (await row.count()) {
        await row.click();
        const opened = await p.waitForFunction((l) => document.querySelector('[data-provider-title]')?.textContent === l, label, { timeout: 5000 }).then(() => true, () => false);
        check(opened, `${scheme}: member opens ${label}`);
      }
      check(!/undefined/.test(await p.locator('body').innerText()), `${scheme}: no "undefined" with ${label} open`);
    }
    await shot(p, `s3c-member-1280-${scheme}`);
    await p.setViewportSize({ width: 390, height: 844 });
    await p.waitForSelector('[data-provider-limited]');
    await shot(p, `s3c-member-390-${scheme}`);
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { fail(`${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const stubs = [];
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    // A fresh stub per account: the stub keeps one signed-in user and its provider edits.
    for (const [port, run] of [[PORT, adminRun], [takePort(), memberRun]]) {
      const base = `http://127.0.0.1:${port}`;
      stubs.push(startStub(port));
      await waitUp(base);
      await run(browser, base);
    }
  } catch (e) {
    fail(`run threw: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    for (const s of stubs) s.kill();
  }
  console.log(failed ? `FAILED ${failed}` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
