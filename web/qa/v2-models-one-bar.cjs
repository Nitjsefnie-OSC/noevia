#!/usr/bin/env node
// Playwright verification + screenshots for the Models page's one bar (owner, 2026-12-08), on #/engine/get: search as you type, the link out to huggingface.co,
// a pasted repository, the two placements, the server's plan (hardware, fit, the card left free, memory estimate, reasons), the model card's settings, no
// sample data, and a server without the plan routes (the section is not there), in light and dark at 1280 and 390 px.
// Runs against the stub with QA_AI_PANE=1 QA_ENGINE_VIEW=1 QA_CATALOG=1, once with QA_MODEL_PLAN=1 and once without.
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
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};
const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
const came = (pr) => pr.then(() => true, () => false);

function startStub(port, plan) {
  return spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_ENGINE_VIEW: '1', QA_CATALOG: '1', QA_MODEL_PLAN: plan ? '1' : '' }, stdio: 'ignore' });
}
async function waitUp(base) {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
async function signIn(p, base) {
  await p.goto(`${base}/ui-v2.html#/chat`);
  const form = p.locator('input[autocomplete^="username"], button:has-text("Use a password instead")');
  try { await form.first().waitFor({ timeout: 4000 }); } catch { return; }
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForSelector('[data-rail], nav, main', { timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}
const SAMPLE = /owner\/fast-9B-GGUF|owner\/chat-27B-GGUF|owner\/large-122B-GGUF|sample data|Preview\./i;
const row = (quant) => `[data-hub-result="synthetic/Big-GGUF"] [data-quant-row="${quant}"]`;
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function run(browser, base, withPlan) {
  for (const scheme of ['light', 'dark']) {
    for (const [w, h] of [[1280, 900], [390, 844]]) {
      const label = `${withPlan ? 'plan' : 'noplan'}-${w}-${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: scheme });
      const p = await ctx.newPage();
      await signIn(p, base);
      await p.goto(`${base}/ui-v2.html#/engine/get`);
      check(await came(p.waitForSelector('[data-hub-search]', { timeout: 15000 })), `${label}: the one bar is there`);
      check(await p.locator('[data-hub-search]').count() === 1, `${label}: exactly one bar`);
      check(!SAMPLE.test(await p.locator('main').first().innerText().catch(() => '')), `${label}: no sample data`);
      await shot(p, `onebar-empty-${label}`);
      await p.locator('[data-hub-search]').pressSequentially('synth', { delay: 40 });
      check(await came(p.waitForSelector('[data-hub-result="synthetic/Big-GGUF"]', { timeout: 10000 })), `${label}: typing searches without pressing anything`);
      if (w === 390) {
        const first = await p.locator('[data-result-button]').first().boundingBox();
        check(!!first && first.y + first.height < h - 60, `${label}: the first result is on screen above the tab bar (${first && Math.round(first.y)})`);
      }
      check(await p.locator('[data-hub-link]').getAttribute('href') === 'https://huggingface.co/models?library=gguf&search=synth', `${label}: the link out carries the words`);
      await shot(p, `onebar-search-${label}`);
      check(await p.locator('[data-placement]').count() === (withPlan ? 1 : 0), `${label}: the placement choice is ${withPlan ? 'offered' : 'not offered'}`);
      await p.fill('[data-hub-search]', 'synthetic/Big-GGUF:Q8_0');
      await p.press('[data-hub-search]', 'Enter');
      check(await came(p.waitForSelector(`${row('Q8_0')}[data-selected]`, { timeout: 10000 })), `${label}: a pasted id:quant opens with that file selected`);
      check(await came(p.waitForSelector('[data-card-settings]', { timeout: withPlan ? 8000 : 1500 })) === withPlan, `${label}: model card settings ${withPlan ? 'shown' : 'hidden'}`);
      if (withPlan) {
        check(await came(p.waitForSelector('[data-plan="fits"]', { timeout: 8000 })), `${label}: the server's plan shows`);
        check(norm(await p.locator('[data-plan-free]').innerText().catch(() => '')) === 'Left free for other models: GPU1.', `${label}: one GPU leaves the other free`);
        check(/^Estimated memory: \d+\.\d GB graphics, \d+\.\d GB system RAM\./.test(norm(await p.locator('[data-plan-estimate]').innerText().catch(() => ''))), `${label}: the estimate shows`);
        await p.click('[data-plan-reasons] summary');
        check(/one card, so the other stays free/.test(await p.locator('[data-plan-reasons]').innerText()), `${label}: the reasons open`);
        await p.locator('[data-plan]').scrollIntoViewIfNeeded();
        await shot(p, `onebar-single-${label}`);
        await p.click('[data-placement] input[value="all-gpus"]');
        check(await came(p.waitForFunction(() => { const e = document.querySelector('[data-plan="fits"]'); return !!e && !document.querySelector('[data-plan-free]'); }, null, { timeout: 8000 })), `${label}: all GPUs plans again and keeps none free`);
        await p.locator('[data-plan]').scrollIntoViewIfNeeded();
        await shot(p, `onebar-all-${label}`);
      } else {
        await p.waitForTimeout(500);
        check(await p.locator('[data-plan], [data-plan-failed]').count() === 0, `${label}: no plan section on a server without the route`);
        await p.locator(row('Q8_0')).scrollIntoViewIfNeeded();
        await shot(p, `onebar-files-${label}`);
      }
      check(await overflow(p) <= 0, `${label}: no horizontal page scroll`);
      await ctx.close();
    }
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { check(false, `${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const stubs = [];
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    for (const [port, withPlan] of [[PORT, true], [takePort(), false]]) {
      const base = `http://127.0.0.1:${port}`;
      stubs.push(startStub(port, withPlan));
      await waitUp(base);
      await run(browser, base, withPlan);
    }
  } catch (e) {
    check(false, `run threw: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    for (const s of stubs) s.kill();
  }
  console.log(failed ? `FAILED ${failed}` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
