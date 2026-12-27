#!/usr/bin/env node
// Playwright verification + screenshots for the S4 AI pane (plan 2026-12-02-single-pane-models-providers §2.3, §2.4, A6, S4): the Noevia engine's Status block
// with two graphics cards (one that runs models, one that does not), a figure not measured yet, RAM, the loaded models and the automatic memory budget line,
// and the member's view (health with no address and no budget), in light and dark at 1280, 768 and 390 px. Runs against the stub with QA_AI_PANE=1 and
// QA_ENGINE_VIEW=1. Every wait targets an element that only appears after the state change it checks; a wait whose absence is the failure is caught and checked.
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
  return spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_ENGINE_VIEW: '1' }, stdio: 'ignore' });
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

const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
/** Waits for the engine health block with a card in it: it only appears once the devices answer is in (it is not on main at all). */
const healthIn = (p) => p.waitForSelector('[data-engine-health] [data-engine-gpu="gpu0"]', { timeout: 15000 }).then(() => true, () => false);

async function adminRun(browser, base) {
  for (const scheme of ['light', 'dark']) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: scheme });
    const p = await ctx.newPage();
    await signIn(p, base, 'qa-v2');
    await openAi(p, base);
    const came = await healthIn(p);
    check(came, `${scheme}: the engine Status block shows the engine health`);
    if (!came) { await shot(p, `s4-missing-1280-${scheme}`); await ctx.close(); continue; }
    const block = p.locator('[data-engine-health]');
    check(norm(await block.locator('[data-engine-machine]').innerText()) === 'On MODELHOST', `${scheme}: the engine machine is named MODELHOST`);
    check(await block.locator('[data-engine-part="gpus"] [data-engine-gpu="gpu0"][data-gpu-role="inference"]').count() === 1, `${scheme}: the card that runs models is in its own part`);
    check(await block.locator('[data-engine-part="other-gpus"] [data-engine-gpu="gpu1"][data-gpu-role="other"]').count() === 1, `${scheme}: the other card is apart`);
    const a = norm(await block.locator('[data-engine-gpu="gpu0"]').innerText());
    check(/GiB of 15\.9 GiB/.test(a) && /41 W/.test(a) && /Busy \d+\s?%/.test(a), `${scheme}: card A shows memory, watts and busy (${a})`);
    check(await block.locator('[data-engine-gpu="gpu0"] [role="meter"]').count() === 1, `${scheme}: card A has a memory bar`);
    const b = norm(await block.locator('[data-engine-gpu="gpu1"] [data-gauge="power"]').innerText());
    check(b === 'Power Not measured yet', `${scheme}: a figure not measured says so (${b})`);
    check(/22\.3 GiB of 61\.5 GiB/.test(norm(await block.locator('[data-engine-part="ram"]').innerText())), `${scheme}: RAM line`);
    check(/Synthetic-27B/.test(await block.locator('[data-engine-part="loaded"]').innerText()), `${scheme}: loaded models listed`);
    const budget = norm(await block.locator('[data-engine-budget]').innerText().catch(() => ''));
    check(budget === 'Memory for models: 71.8 GiB (VRAM 31.8 GiB + RAM 40 GiB)', `${scheme}: budget line (${budget})`);
    const txt = await block.innerText();
    check(!/—|This machine|This server/.test(txt), `${scheme}: no dash, never "This machine"`);
    await block.scrollIntoViewIfNeeded();
    await shot(p, `s4-engine-health-1280-${scheme}`);
    for (const [w, h] of [[768, 1000], [390, 844]]) {
      await p.setViewportSize({ width: w, height: h });
      await p.waitForSelector('[data-engine-health] [data-engine-budget]');
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 0, `${scheme} ${w}: no horizontal page scroll (${overflow})`);
      const box = await p.locator('[data-engine-health]').boundingBox();
      check(box && box.width <= w, `${scheme} ${w}: the block fits the width (${box && box.width})`);
      await p.locator('[data-engine-health]').scrollIntoViewIfNeeded();
      await shot(p, `s4-engine-health-${w}-${scheme}`);
    }
    await ctx.close();
  }
}

async function memberRun(browser, base) {
  for (const scheme of ['light', 'dark']) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: scheme });
    const p = await ctx.newPage();
    const asked = [];
    p.on('request', (r) => asked.push(new URL(r.url()).pathname));
    await signIn(p, base, 'qa-member');
    await openAi(p, base);
    await p.waitForSelector('[data-provider-limited]');
    const came = await healthIn(p);
    check(came, `${scheme}: a member sees the engine health`);
    if (came) {
      const block = p.locator('[data-engine-health]');
      check(norm(await block.locator('[data-engine-machine]').innerText()) === 'On MODELHOST', `${scheme}: member: machine named from the devices answer`);
      check(await block.locator('[data-engine-budget]').count() === 0, `${scheme}: member: no budget line`);
      check(await block.locator('[data-gauge]').count() === 0, `${scheme}: member: no gauges outside the reduced answer`);
      check(!/10\.250|http:\/\//.test(await p.locator('[data-provider-detail]').innerText()), `${scheme}: member: no machine address`);
      check(!asked.includes('/api/models/inference-budget'), `${scheme}: member never asks for the budget`);
      await block.scrollIntoViewIfNeeded();
    }
    await shot(p, `s4-member-1280-${scheme}`);
    await p.setViewportSize({ width: 390, height: 844 });
    await p.waitForSelector('[data-provider-limited]');
    if (came) await p.locator('[data-engine-health]').scrollIntoViewIfNeeded();
    await shot(p, `s4-member-390-${scheme}`);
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
