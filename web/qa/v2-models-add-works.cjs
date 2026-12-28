#!/usr/bin/env node
// Playwright verification + screenshots for "Add a model" (feat/models-add-works + feat/models-simpler):
// - 320px German true black (de-DE, black, also 200% text): PR #4925 fitVerdict + 1 suggested version / "18 andere Größen" fold
//   + planted faults (missing verdict, unknown verdict, no suggested version, only one version) + unknown publisher + slow search Stop + zero overflow.
// - 393px phone (en-GB, light): all of the above in English + 44 px touch targets + zero overflow.
// - 1280px desktop (en-GB, dark): all of the above + approve dialog with extra yes + download finishes into Installed list.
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
let passed = 0;
const check = (ok, m) => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const came = (pr) => pr.then(() => true, () => false);
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

// Synthetic PR #4925-shaped search & repo payloads (never merges PR #4925; made-up model names only).
const MANY_19 = Array.from({ length: 19 }, (_, i) => {
  const quant = i === 4 ? 'Q4_K_M' : `Q${i + 1}`;
  return { quant, path: `Synth-19-${quant}.gguf`, bytes: (i + 2) * 1e9, fitVerdict: quant === 'Q4_K_M' ? 'beside' : i > 15 ? 'does_not_fit' : 'instead' };
});
const SIMPLER_SEARCH = {
  budgetGb: 28.8,
  fitBudgets: { besideGb: 0.5, insteadGb: 28.8, totalVramGb: 31.8, usedVramGb: 28.3, freeVramGb: 3.5, cardFloorGb: 1.5, readAt: '2026-12-27T21:35:00Z' },
  counts: { found: 6, shown: 6, hiddenUntrusted: 0, hiddenUnsuitable: 0 },
  trusted: ['synth-org'],
  results: [
    {
      id: 'synth-org/Many-19-GGUF', owner: 'synth-org', downloads: 900, trusted: true,
      options: MANY_19.map((q) => ({ path: q.path, bytes: q.bytes, shards: 1, gb: q.bytes / 1e9, quant: q.quant, fits: false, fitVerdict: q.fitVerdict, reasons: [] })),
      best: { path: 'Synth-19-Q4_K_M.gguf', bytes: 6e9, shards: 1, gb: 6, quant: 'Q4_K_M', fits: false, fitVerdict: 'beside', reasons: [] },
      smallestFitVerdict: 'beside', downloaded: [],
    },
    // Planted fault: only one version.
    {
      id: 'synth-org/Solo-Instead-GGUF', owner: 'synth-org', downloads: 600, trusted: true,
      options: [{ path: 'Solo-Q4_K_M.gguf', bytes: 14e9, shards: 1, gb: 14, quant: 'Q4_K_M', fits: false, fitVerdict: 'instead', reasons: [] }],
      best: { path: 'Solo-Q4_K_M.gguf', bytes: 14e9, shards: 1, gb: 14, quant: 'Q4_K_M', fits: false, fitVerdict: 'instead', reasons: [] },
      smallestFitVerdict: 'instead', downloaded: [],
    },
    // Planted fault: no suggested version (`best: null`), 3 versions.
    {
      id: 'synth-org/NoBest-TooBig-GGUF', owner: 'synth-org', downloads: 400, trusted: true,
      options: [
        { path: 'NoBest-Q4.gguf', bytes: 42e9, shards: 1, gb: 42, quant: 'Q4', fits: true, fitVerdict: 'does_not_fit', reasons: [] },
        { path: 'NoBest-Q8.gguf', bytes: 78e9, shards: 1, gb: 78, quant: 'Q8', fits: true, fitVerdict: 'does_not_fit', reasons: [] },
        { path: 'NoBest-F16.gguf', bytes: 0, shards: 1, gb: 0, quant: 'F16', fits: true, fitVerdict: null, reasons: [] },
      ],
      best: null, smallestFitVerdict: 'does_not_fit', downloaded: [],
    },
    // Null verdict -> "Not checked yet" / "Noch nicht geprüft".
    {
      id: 'synth-org/Unchecked-Null-GGUF', owner: 'synth-org', downloads: 200, trusted: true,
      options: [{ path: 'Unchecked-Q4.gguf', bytes: 0, shards: 1, gb: 0, quant: 'Q4', fits: false, fitVerdict: null, reasons: [] }],
      best: null, smallestFitVerdict: null, downloaded: [],
    },
    // Planted fault: older server without `fitVerdict` / `smallestFitVerdict` (old `fits: true` ignored).
    {
      id: 'synth-org/Legacy-NoVerdict-GGUF', owner: 'synth-org', downloads: 150, trusted: true,
      options: [{ path: 'Legacy-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, reasons: [] }],
      best: { path: 'Legacy-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, reasons: [] },
      downloaded: [],
    },
    // Planted fault: unknown verdict value -> must show nothing, never raw word.
    {
      id: 'synth-org/Bogus-Verdict-GGUF', owner: 'synth-org', downloads: 100, trusted: true,
      options: [{ path: 'Bogus-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, fitVerdict: 'warp_drive', reasons: [] }],
      best: { path: 'Bogus-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, fitVerdict: 'warp_drive', reasons: [] },
      smallestFitVerdict: 'warp_drive', downloaded: [],
    },
  ],
};
const mkGroup = (quant, filePath, bytes) => ({ shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path: filePath, bytes }], fit: [] });
const SIMPLER_REPOS = {
  'synth-org/Many-19-GGUF': MANY_19.map((q) => mkGroup(q.quant, q.path, q.bytes)),
  'synth-org/Solo-Instead-GGUF': [mkGroup('Q4_K_M', 'Solo-Q4_K_M.gguf', 14e9)],
  'synth-org/NoBest-TooBig-GGUF': [mkGroup('Q4', 'NoBest-Q4.gguf', 42e9), mkGroup('Q8', 'NoBest-Q8.gguf', 78e9), mkGroup('F16', 'NoBest-F16.gguf', 0)],
  'synth-org/Unchecked-Null-GGUF': [mkGroup('Q4', 'Unchecked-Q4.gguf', 0)],
  'synth-org/Legacy-NoVerdict-GGUF': [mkGroup('Q4', 'Legacy-Q4.gguf', 4e9)],
  'synth-org/Bogus-Verdict-GGUF': [mkGroup('Q4', 'Bogus-Q4.gguf', 4e9)],
};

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
    localStorage.setItem('noevia.v2.theme', JSON.stringify(th === 'light' ? 'light' : 'dark'));
    if (th === 'black') localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true }));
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

async function runViewport(browser, base, { name, width, height, locale, colorScheme, theme, phone = false, testLargeText = false, completeDownload = false }) {
  const ctx = await browser.newContext({
    viewport: { width, height }, locale, colorScheme, deviceScaleFactor: 2, reducedMotion: 'reduce',
    ...(phone ? { isMobile: true, hasTouch: true } : {}),
  });
  const p = await ctx.newPage();
  p.on('pageerror', (e) => check(false, `${name}: page error ${e.message}`));
  await p.route('**/api/model-manager/search?*', async (route) => {
    const u = new URL(route.request().url());
    if (u.searchParams.get('q') === 'simpler') {
      await route.fulfill({ json: SIMPLER_SEARCH });
      return;
    }
    await route.continue();
  });
  await p.route('**/api/model-manager/search/repo?*', async (route) => {
    const u = new URL(route.request().url());
    const repo = u.searchParams.get('repo') || '';
    if (repo in SIMPLER_REPOS) {
      await route.fulfill({ json: { repo, groups: SIMPLER_REPOS[repo], gated: '' } });
      return;
    }
    await route.continue();
  });

  await signIn(p, base, theme);
  await p.goto(`${base}/ui-v2.html#/engine/get`);
  check(await came(p.waitForSelector('[data-hub-search]', { timeout: 15000 })), `${name}: search bar mounted`);
  if (theme === 'black') {
    const bg = await p.evaluate(() => getComputedStyle(document.body).backgroundColor);
    check(bg === 'rgb(0, 0, 0)', `${name}: true black stays black (${bg})`);
  }

  // 0. Search "simpler" -> verify PR #4925 fitVerdict + Item 1 folding + all 4 search planted faults.
  const isDe = locale === 'de-DE';
  await p.fill('[data-hub-search]', 'simpler');
  await p.press('[data-hub-search]', 'Enter');
  check(await came(p.waitForSelector('[data-hub-result="synth-org/Bogus-Verdict-GGUF"]', { timeout: 10000 })), `${name}: PR #4925 search results shown`);
  const chip = async (repo) => (await p.locator(`[data-hub-result="${repo}"] [data-fit-chip]`).innerText()).trim();
  check((await chip('synth-org/Many-19-GGUF')) === (isDe ? 'Passt neben das geladene Modell' : 'Fits beside the loaded model'), `${name}: beside verdict`);
  check((await chip('synth-org/Solo-Instead-GGUF')) === (isDe ? 'Passt nur statt des geladenen Modells' : 'Fits only instead of the loaded model'), `${name}: instead verdict`);
  check((await chip('synth-org/NoBest-TooBig-GGUF')) === (isDe ? 'Zu groß für deine Karten' : 'Too big for your cards'), `${name}: does_not_fit verdict`);
  check((await chip('synth-org/Unchecked-Null-GGUF')) === (isDe ? 'Noch nicht geprüft' : 'Not checked yet'), `${name}: null verdict`);
  check(await p.locator('[data-hub-result="synth-org/Legacy-NoVerdict-GGUF"] [data-fit-chip]').count() === 0, `${name}: older server without fitVerdict shows nothing`);
  check(await p.locator('[data-hub-result="synth-org/Bogus-Verdict-GGUF"] [data-fit-chip]').count() === 0, `${name}: unknown fitVerdict shows nothing`);
  check(!(await p.locator('body').innerText()).includes('warp_drive'), `${name}: raw unknown verdict never shown`);
  await shot(p, `models-add-verdicts-${name}`);

  // Expand 19-version model -> ONLY 1 suggested version shown + "18 other sizes" button.
  await p.click('[data-hub-result="synth-org/Many-19-GGUF"] [data-result-button]');
  check(await came(p.waitForSelector('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]', { timeout: 10000 })), `${name}: 18 other sizes button shown`);
  check(await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-quant-row]').count() === 1, `${name}: only 1 suggested version visible initially`);
  check(await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-suggested]').count() === 1, `${name}: suggested badge on server pick`);
  const foldText = (await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]').innerText()).trim();
  check(foldText === (isDe ? '18 andere Größen' : '18 other sizes'), `${name}: counted fold label (${foldText})`);
  if (phone) {
    const foldH = await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]').evaluate((e) => e.getBoundingClientRect().height);
    check(foldH >= 43.5, `${name}: fold button 44 px touch target (${Math.round(foldH)})`);
  }
  await p.locator('[data-hub-result="synth-org/Many-19-GGUF"]').scrollIntoViewIfNeeded();
  await shot(p, `models-add-folded-${name}`);

  // Click "18 other sizes" -> expands all 19 versions; click again -> folds back to 1.
  await p.click('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]');
  check(await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-quant-row]').count() === 19, `${name}: all 19 versions visible when unfolded`);
  await shot(p, `models-add-expanded-${name}`);
  await p.click('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]');
  check(await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-quant-row]').count() === 1, `${name}: folded back to 1 version`);

  // Planted fault: only one version -> 1 row, NO fold button.
  await p.click('[data-hub-result="synth-org/Solo-Instead-GGUF"] [data-result-button]');
  check(await came(p.waitForSelector('[data-hub-result="synth-org/Solo-Instead-GGUF"] [data-quant-row="Q4_K_M"]', { timeout: 10000 })), `${name}: solo version opens`);
  check(await p.locator('[data-hub-result="synth-org/Solo-Instead-GGUF"] [data-other-sizes]').count() === 0, `${name}: solo version has no fold button`);

  // Planted fault: no suggested version (`best: null`) -> all 3 rows shown, NO suggested badge, NO fold button.
  await p.click('[data-hub-result="synth-org/NoBest-TooBig-GGUF"] [data-result-button]');
  check(await came(p.waitForSelector('[data-hub-result="synth-org/NoBest-TooBig-GGUF"] [data-quant-row="Q4"]', { timeout: 10000 })), `${name}: no-best repo opens`);
  check(await p.locator('[data-hub-result="synth-org/NoBest-TooBig-GGUF"] [data-quant-row]').count() === 3, `${name}: all 3 versions shown when server marks none`);
  check(await p.locator('[data-hub-result="synth-org/NoBest-TooBig-GGUF"] [data-suggested]').count() === 0, `${name}: claims nothing when server marks none`);
  check(await p.locator('[data-hub-result="synth-org/NoBest-TooBig-GGUF"] [data-other-sizes]').count() === 0, `${name}: no fold button when server marks none`);
  check(await overflow(p) <= 1, `${name}: no horizontal overflow on simpler results`);

  if (testLargeText) {
    await p.addStyleTag({ content: 'html{font-size:200%!important}' });
    await p.waitForTimeout(200);
    await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-quant-row="Q4_K_M"]').scrollIntoViewIfNeeded();
    await p.waitForTimeout(100);
    await shot(p, `models-add-200pct-${name}`);
    const foldClip = await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-other-sizes="18"]').evaluate((e) => e.scrollWidth - e.clientWidth);
    check(foldClip <= 1, `${name}: fold button text not clipped at 200% text (${foldClip})`);
    const dlPoke = await p.locator('[data-hub-result="synth-org/Many-19-GGUF"] [data-quant-row="Q4_K_M"]').evaluate((li) => {
      const btn = li.querySelector('[data-quant-download]');
      return btn ? btn.getBoundingClientRect().right - li.getBoundingClientRect().right : 0;
    });
    check(dlPoke <= 1, `${name}: download button stays inside quant card at 200% text (${Math.round(dlPoke)})`);
    check(await overflow(p) <= 1, `${name}: no horizontal overflow at 200% text (${await overflow(p)})`);
    await p.addStyleTag({ content: 'html{font-size:100%!important}' });
    await p.waitForTimeout(100);
  }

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
    await runViewport(browser, base, { name: '320-de-black', width: 320, height: 760, locale: 'de-DE', colorScheme: 'dark', theme: 'black', phone: true, testLargeText: true, completeDownload: false });
    await runViewport(browser, base, { name: '393-en-light', width: 393, height: 852, locale: 'en-GB', colorScheme: 'light', theme: 'light', phone: true, completeDownload: false });
    await runViewport(browser, base, { name: '1280-en-dark', width: 1280, height: 900, locale: 'en-GB', colorScheme: 'dark', theme: 'dark', completeDownload: true });
  } catch (e) {
    check(false, `run threw: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    stub.kill();
  }
  console.log(`SUMMARY: ${failed === 0 ? 'PASS' : 'FAIL'} (${passed} passed, ${failed} failed)`);
  process.exit(failed === 0 ? 0 : 1);
})();
