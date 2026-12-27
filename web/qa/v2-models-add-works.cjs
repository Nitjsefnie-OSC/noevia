#!/usr/bin/env node
// Playwright verification + screenshots for "Add a model" (feat/models-add-works):
// - 320px German (de-DE, light): unknown publisher badge ("Nicht auf deiner Vertrauensliste"),
//   approve dialog with extra yes checkbox ("Ich vertraue community-lab..."), slow search + Stopp button, zero overflow.
// - 393px phone (en-GB, light): search + unknown publisher + extra yes + slow search Stop + zero overflow.
// - 1280px desktop (en-GB, dark): search showing trusted + untrusted results (ignoring search's 6 GB smallestFit),
//   approve dialog with extra yes, download finishes and appears in the installed list.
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
const came = (pr) => pr.then(() => true, () => false);
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function shot(p, name) {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
}

async function waitDialogSettled(p, sel) {
  await p.waitForSelector(sel, { timeout: 10000 });
  await p.waitForFunction((s) => {
    const el = document.querySelector(s);
    if (!el) return false;
    const cs = getComputedStyle(el);
    return Number(cs.opacity) >= 0.99;
  }, sel, { timeout: 5000 }).catch(() => undefined);
  await p.waitForTimeout(120);
}

function startStub(port, extraEnv = {}) {
  return spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: {
      ...process.env,
      QA_DIST: DIST,
      QA_AI_PANE: '1',
      QA_ENGINE_VIEW: '1',
      QA_CATALOG: '1',
      QA_MODEL_PLAN: '1',
      QA_SEARCH_DELAY_MS: '5000',
      QA_CATALOG_DL_MS: '3500',
      ...extraEnv,
    },
    stdio: 'ignore',
  });
}

async function waitUp(base) {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, base, theme) {
  await p.goto(`${base}/ui-v2.html#/chat`);
  await p.evaluate((th) => {
    localStorage.setItem('noevia.v2.theme', JSON.stringify(th));
  }, theme);
  const form = p.locator('input[autocomplete^="username"], button:has-text("Use a password instead"), button:has-text("Stattdessen Passwort verwenden")');
  try { await form.first().waitFor({ timeout: 4000 }); } catch { return; }
  const use = p.locator('button:has-text("Use a password instead"), button:has-text("Stattdessen Passwort verwenden")');
  if (await use.count()) await use.first().click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForSelector('[data-rail], nav, main', { timeout: 15000 });
  const later = p.locator('button:has-text("Set up later"), button:has-text("Später einrichten")');
  if (await later.count()) await later.first().click();
}

async function runViewport(browser, base, { name, width, height, locale, colorScheme, theme, completeDownload = false }) {
  const ctx = await browser.newContext({ viewport: { width, height }, locale, colorScheme });
  const p = await ctx.newPage();
  await signIn(p, base, theme);
  await p.goto(`${base}/ui-v2.html#/engine/get`);
  check(await came(p.waitForSelector('[data-hub-search]', { timeout: 15000 })), `${name}: search bar mounted`);

  // 1. Search "whisper" -> finds untrusted publisher with badge (never hidden, never "Nothing found").
  await p.fill('[data-hub-search]', 'whisper');
  await p.press('[data-hub-search]', 'Enter');
  check(await came(p.waitForSelector('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]', { timeout: 10000 })), `${name}: untrusted whisper result shown`);
  check(await p.locator('[data-hub-result="community-lab/Whisper-Tiny-GGUF"] [data-untrusted-publisher]').count() === 1, `${name}: untrusted badge shown`);
  check(await p.locator('[data-search-none]').count() === 0, `${name}: no false Nothing found`);
  check(await overflow(p) <= 0, `${name}: no horizontal overflow on search results`);

  // 2. Start a slow search -> searching status + Stop button + old results kept.
  await p.fill('[data-hub-search]', 'slow');
  await p.press('[data-hub-search]', 'Enter');
  check(await came(p.waitForSelector('[data-search-stop]', { timeout: 5000 })), `${name}: Stop button shown during slow search`);
  check(await p.locator('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]').count() === 1, `${name}: previous results kept while searching`);
  await shot(p, `models-add-searching-${name}`);
  await p.click('[data-search-stop]');
  check(await came(p.waitForSelector('[data-search-stopped]', { timeout: 5000 })), `${name}: Stop ended search cleanly`);
  check(await p.locator('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]').count() === 1, `${name}: previous results still kept after Stop`);
  check(await overflow(p) <= 0, `${name}: no horizontal overflow after Stop`);

  // 3. Expand untrusted repo, click Download -> approve dialog with extra yes checkbox.
  await p.click('[data-hub-result="community-lab/Whisper-Tiny-GGUF"] [data-result-button]');
  check(await came(p.waitForSelector('[data-hub-result="community-lab/Whisper-Tiny-GGUF"] [data-quant-download]', { timeout: 10000 })), `${name}: quant row opened`);
  await p.click('[data-hub-result="community-lab/Whisper-Tiny-GGUF"] [data-quant-download]');
  await waitDialogSettled(p, '[data-approve-download]');
  check(await p.locator('[data-approve-untrusted]').count() === 1, `${name}: untrusted warning inside approve dialog`);
  const warnText = await p.locator('[data-approve-untrusted]').innerText();
  check(/MODELHOST/.test(warnText), `${name}: approve dialog names machine risk (${warnText})`);
  check(await p.locator('[data-approve-confirm]').isDisabled(), `${name}: Download disabled before extra yes`);
  await shot(p, `models-add-untrusted-dialog-${name}`);

  if (completeDownload) {
    // Tick the extra yes, confirm download, and verify it finishes & appears in Installed models.
    await p.click('[data-approve-untrusted-confirm]');
    check(!(await p.locator('[data-approve-confirm]').isDisabled()), `${name}: Download enabled after extra yes`);
    await p.click('[data-approve-confirm]');
    check(await came(p.waitForSelector('[data-download-result]', { timeout: 8000 })), `${name}: download queued notice`);
    // Wait for the synthetic download to finish and appear in the Installed models list on this page!
    check(await came(p.waitForSelector('[data-model="Whisper-Tiny-Q4_K_M"]', { timeout: 15000 })), `${name}: finished model appears in Installed list`);
    await p.waitForSelector('[data-downloads-tray] [data-job-status="done"]', { timeout: 5000 }).catch(() => undefined);
    await p.locator('[data-model="Whisper-Tiny-Q4_K_M"]').scrollIntoViewIfNeeded();
    await shot(p, `models-add-finished-${name}`);
  } else {
    // Close dialog via Escape to verify keyboard dismissal cleanly.
    await p.keyboard.press('Escape');
    await p.waitForTimeout(150);
  }
  check(await overflow(p) <= 0, `${name}: zero horizontal overflow at end`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { check(false, `${DIST} has no index.html`); process.exit(1); }
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const stub = startStub(port);
  let browser;
  try {
    await waitUp(base);
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await runViewport(browser, base, { name: '320-de-light', width: 320, height: 760, locale: 'de-DE', colorScheme: 'light', theme: 'light', completeDownload: false });
    await runViewport(browser, base, { name: '393-en-light', width: 393, height: 852, locale: 'en-GB', colorScheme: 'light', theme: 'light', completeDownload: false });
    await runViewport(browser, base, { name: '1280-en-dark', width: 1280, height: 900, locale: 'en-GB', colorScheme: 'dark', theme: 'dark', completeDownload: true });
  } catch (e) {
    check(false, `run threw: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    stub.kill();
  }
  console.log(`SUMMARY: ${failed === 0 ? 'PASS' : 'FAIL'} (${failed} failed)`);
  process.exit(failed === 0 ? 0 : 1);
})();
